//! 把一頁裡的圖片畫在同一張畫布上，再裁成要放進 Excel 的圖片。

use std::io::Cursor;

use hayro_interpret::kurbo::{Affine, Point, Rect};
use hayro_interpret::{Image, ImageData};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageFormat, Pixel, Rgba, RgbaImage};

use crate::pdf::visible_color;

/// 畫布上每 pt 有幾個像素（200 dpi）
const SCALE: f64 = 200.0 / 72.0;
/// 畫布最多有幾個像素；頁面太大時降低解析度，以免記憶體不足
const MAX_PIXELS: f64 = 5e7;
/// 相距在此範圍內視為同一張圖（pt），例如 Logo 的圖案和旁邊的字
const PART_GAP: f64 = 18.0;
/// 分屬不同儲存格時，相距在此範圍內才算同一張圖（pt），例如蓋在框線上的印章
const TOUCHING_GAP: f64 = 5.0;
/// 比這小的是擦掉文字後剩下的雜點（pt）
const MIN_PART_SIZE: f64 = 1.5;
/// 長或寬比這小的不算圖片（pt）
const MIN_PICTURE_SIZE: f64 = 5.0;

/// 要放進 Excel 的圖片
pub struct Picture {
    /// 在頁面上的範圍
    pub area: Rect,
    /// PNG 或 JPEG 檔的內容
    pub data: Vec<u8>,
}

#[derive(Default)]
pub struct Canvas {
    /// 整頁的畫面，沒有畫到圖片的地方是透明的
    pixels: RgbaImage,
    /// 實際使用的 `SCALE`
    scale: f64,
    /// 每張圖片在頁面上的範圍
    areas: Vec<Rect>,
}

/// 解開圖片，並回傳把像素座標換算成原圖座標的倍率。解不開或資料不完整時回傳 `None`。
pub fn decode(image: &Image<'_, '_>) -> Option<(RgbaImage, Affine)> {
    let mut decoded = None;
    match image {
        Image::Raster(raster) => raster.with_rgba(
            |data, alpha| {
                let (width, height) = (data.width() as usize, data.height() as usize);
                let mut pixels: Vec<u8> = match &data {
                    ImageData::Rgb(d) => {
                        let (pixels, _) = d.data.as_chunks();
                        pixels
                            .iter()
                            .flat_map(|&[r, g, b]| [r, g, b, 255])
                            .collect()
                    }
                    ImageData::Luma(d) => d.data.iter().flat_map(|&l| [l, l, l, 255]).collect(),
                };
                // 遮罩的大小可以和圖片不同
                if let Some(mask) = alpha {
                    let (mask_width, mask_height) = (mask.width as usize, mask.height as usize);
                    for (i, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        let x = i % width * mask_width / width;
                        let y = i / width * mask_height / height;
                        pixel[3] = mask.data.get(y * mask_width + x).copied().unwrap_or(255);
                    }
                }
                decoded = Some((data.width(), data.height(), data.scale_factors(), pixels));
            },
            None,
        ),
        Image::Stencil(stencil) => stencil.with_stencil(
            |mask, paint| {
                let Some(color) = visible_color(paint) else {
                    return;
                };
                let [_, r, g, b] = color.to_be_bytes();
                let pixels = mask.data.iter().flat_map(|&a| [r, g, b, a]).collect();
                decoded = Some((mask.width, mask.height, mask.scale_factors, pixels));
            },
            None,
        ),
    }
    let (width, height, (x_scale, y_scale), pixels) = decoded?;
    let is_empty = pixels.is_empty();
    let image = RgbaImage::from_raw(width, height, pixels)?;
    let scale = Affine::scale_non_uniform(x_scale.into(), y_scale.into());
    (!is_empty).then_some((image, scale))
}

/// 疊在白紙上看到的顏色
pub fn on_white(pixel: &Rgba<u8>) -> [u8; 3] {
    let [r, g, b, a] = pixel.0.map(u32::from);
    [r, g, b].map(|c| ((c * a + 255 * (255 - a) + 127) / 255) as u8)
}

fn is_ink(pixel: &Rgba<u8>) -> bool {
    on_white(pixel).iter().any(|&c| c < 240)
}

fn gap(a: Rect, b: Rect) -> f64 {
    let x = (a.x0.max(b.x0) - a.x1.min(b.x1)).max(0.0);
    let y = (a.y0.max(b.y0) - a.y1.min(b.y1)).max(0.0);
    x.max(y)
}

/// 反覆把 `is_near` 的範圍併成一塊，直到沒有可以併的。
fn merge_areas(mut areas: Vec<Rect>, is_near: impl Fn(Rect, Rect) -> bool) -> Vec<Rect> {
    let mut merged: Vec<Rect> = Vec::new();
    while let Some(area) = areas.pop() {
        match merged.iter().position(|&other| is_near(area, other)) {
            // 範圍變大後可能碰到別塊，要重新比對
            Some(i) => areas.push(area.union(merged.swap_remove(i))),
            None => merged.push(area),
        }
    }
    merged
}

impl Canvas {
    /// 把圖片畫在 `clip` 範圍內。
    pub fn draw(&mut self, image: &RgbaImage, transform: Affine, page: Rect, clip: Rect) {
        if self.pixels.is_empty() {
            self.scale = SCALE.min((MAX_PIXELS / page.area()).sqrt());
            let size = |length: f64| (length * self.scale).ceil() as u32;
            self.pixels = RgbaImage::new(size(page.width()), size(page.height()));
        }
        let bounds = Rect::new(0.0, 0.0, image.width().into(), image.height().into());
        let area = transform.transform_rect_bbox(bounds);
        let area = area.intersect(clip).intersect(page);
        let to_image = (Affine::scale(self.scale) * transform).inverse();
        if area.area() <= 0.0 || !to_image.is_finite() {
            return;
        }
        self.areas.push(area);

        // 縮小時每個像素多取幾點平均，細線才不會斷掉
        let shrink = to_image.determinant().abs().sqrt();
        let samples = shrink.ceil().clamp(1.0, 4.0) as u32;
        let offset = |i: u32| (f64::from(i) + 0.5) / f64::from(samples);
        let ((x0, x1), (y0, y1)) = self.pixel_range(area);
        for (x, y) in (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))) {
            let (mut sum, mut count) = ([0; 4], 0);
            for i in 0..samples * samples {
                let point = Point::new(
                    f64::from(x) + offset(i % samples),
                    f64::from(y) + offset(i / samples),
                );
                let point = to_image * point;
                if point.x < 0.0 || point.y < 0.0 {
                    continue;
                }
                let Some(pixel) = image.get_pixel_checked(point.x as u32, point.y as u32) else {
                    continue;
                };
                let [r, g, b, a] = pixel.0.map(u32::from);
                for (sum, value) in sum.iter_mut().zip([r * a, g * a, b * a, a]) {
                    *sum += value;
                }
                count += 1;
            }
            // 沒有取到點或全透明時，不透明度是 0，不會畫上去
            let [r, g, b, a] = sum;
            let average = |sum: u32, count| sum.checked_div(count).unwrap_or(0) as u8;
            let color = [
                average(r, a),
                average(g, a),
                average(b, a),
                average(a, count),
            ];
            self.pixels.get_pixel_mut(x, y).blend(&Rgba(color));
        }
    }

    /// 頁面上的範圍對應到哪些像素，尾端不含在內
    fn pixel_range(&self, area: Rect) -> ((u32, u32), (u32, u32)) {
        let range = |from: f64, to: f64, size: u32| {
            let from = (from * self.scale).floor().max(0.0) as u32;
            let to = (to * self.scale).ceil().max(0.0) as u32;
            (from.min(size), to.min(size))
        };
        (
            range(area.x0, area.x1, self.pixels.width()),
            range(area.y0, area.y1, self.pixels.height()),
        )
    }

    /// 裁出要放進 Excel 的圖片。
    ///
    /// 有些圖是整頁的畫面，連文字和框線都在裡面。`texts` 和 `lines` 是已經轉成儲存格的部分，
    /// 要先擦掉才不會重複，剩下的再依遠近分成一張張圖。`cell_at` 回傳某個位置在哪個儲存格。
    pub fn into_pictures<C: PartialEq>(
        mut self,
        texts: &[Rect],
        lines: &[Rect],
        cell_at: impl Fn(Point) -> C,
    ) -> Vec<Picture> {
        let mut pictures = Vec::new();
        // 印表機會把一張圖切成好幾塊
        let areas = merge_areas(std::mem::take(&mut self.areas), |a, b| gap(a, b) <= 0.5);
        for area in areas {
            let is_background = texts.iter().any(|text| area.contains(text.center()));
            let parts = if is_background {
                for &rect in texts.iter().chain(lines) {
                    self.erase(rect);
                }
                merge_areas(self.ink_parts(area), |a, b| {
                    let gap = gap(a, b);
                    gap <= TOUCHING_GAP
                        || gap <= PART_GAP && cell_at(a.center()) == cell_at(b.center())
                })
            } else {
                vec![area]
            };
            for part in parts {
                if part.width().min(part.height()) >= MIN_PICTURE_SIZE {
                    pictures.extend(self.crop(part, is_background));
                }
            }
        }
        pictures.sort_by(|a: &Picture, b| a.area.y0.total_cmp(&b.area.y0));
        pictures
    }

    fn erase(&mut self, area: Rect) {
        let ((x0, x1), (y0, y1)) = self.pixel_range(area);
        for (x, y) in (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))) {
            *self.pixels.get_pixel_mut(x, y) = Rgba([0; 4]);
        }
    }

    /// 找出範圍內每一塊相連的圖案，不含雜點
    fn ink_parts(&self, area: Rect) -> Vec<Rect> {
        let ((x0, x1), (y0, y1)) = self.pixel_range(area);
        let width = (x1 - x0) as usize;
        let index = |x: u32, y: u32| (y - y0) as usize * width + (x - x0) as usize;
        let mut pending: Vec<bool> = (y0..y1)
            .flat_map(|y| (x0..x1).map(move |x| (x, y)))
            .map(|(x, y)| is_ink(self.pixels.get_pixel(x, y)))
            .collect();

        let mut parts = Vec::new();
        for (x, y) in (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))) {
            if !std::mem::take(&mut pending[index(x, y)]) {
                continue;
            }
            let (mut left, mut right, mut top, mut bottom) = (x, x, y, y);
            let mut stack = vec![(x, y)];
            while let Some((x, y)) = stack.pop() {
                (left, right) = (left.min(x), right.max(x));
                (top, bottom) = (top.min(y), bottom.max(y));
                for y in y.saturating_sub(1).max(y0)..(y + 2).min(y1) {
                    for x in x.saturating_sub(1).max(x0)..(x + 2).min(x1) {
                        if std::mem::take(&mut pending[index(x, y)]) {
                            stack.push((x, y));
                        }
                    }
                }
            }
            let part = Rect::new(
                f64::from(left) / self.scale,
                f64::from(top) / self.scale,
                f64::from(right + 1) / self.scale,
                f64::from(bottom + 1) / self.scale,
            );
            if part.width().max(part.height()) >= MIN_PART_SIZE {
                parts.push(part);
            }
        }
        parts
    }

    /// 裁下一塊圖片。從整頁畫面裁下來的要去背，底下的儲存格才看得到。
    fn crop(&self, area: Rect, remove_white: bool) -> Option<Picture> {
        // 座標剛好在像素邊界上時，避免浮點誤差多裁一排
        let ((x0, x1), (y0, y1)) = self.pixel_range(area.inset(-1e-6));
        let image = RgbaImage::from_fn(x1.checked_sub(x0)?, y1.checked_sub(y0)?, |x, y| {
            let pixel = *self.pixels.get_pixel(x0 + x, y0 + y);
            match remove_white {
                true if !is_ink(&pixel) => Rgba([255, 255, 255, 0]),
                true => {
                    let [r, g, b] = on_white(&pixel);
                    Rgba([r, g, b, 255])
                }
                false => pixel,
            }
        });
        if !image.pixels().any(|p| p.0[3] > 0) {
            return None;
        }
        let is_opaque = image.pixels().all(|p| p.0[3] == 255);
        let image = DynamicImage::from(image);
        let mut data = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut data), ImageFormat::Png)
            .ok()?;
        // 照片存成 JPEG 小很多；線條圖用 PNG 才清楚
        if is_opaque {
            let mut jpeg = Vec::new();
            let encoder = JpegEncoder::new_with_quality(&mut jpeg, 90);
            image.to_rgb8().write_with_encoder(encoder).ok()?;
            if jpeg.len() * 2 < data.len() {
                data = jpeg;
            }
        }
        Some(Picture { area, data })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: Rect = Rect::new(0.0, 0.0, 100.0, 100.0);

    /// 每 pt 一個像素的白底圖，`black` 的範圍塗黑
    fn page_image(black: &[Rect]) -> RgbaImage {
        RgbaImage::from_fn(100, 100, |x, y| {
            let point = Point::new(f64::from(x) + 0.5, f64::from(y) + 0.5);
            let is_black = black.iter().any(|rect| rect.contains(point));
            Rgba(if is_black { [0, 0, 0, 255] } else { [255; 4] })
        })
    }

    fn areas(pictures: &[Picture]) -> Vec<[f64; 4]> {
        let areas = pictures.iter().map(|p| p.area);
        let mut areas: Vec<_> = areas
            .map(|a| [a.x0, a.y0, a.x1, a.y1].map(f64::round))
            .collect();
        areas.sort_by(|a, b| a.partial_cmp(b).unwrap());
        areas
    }

    /// 整頁的畫面切成上下兩張；擦掉文字和框線後，兩塊相近的 Logo 是一張圖，隔著框線的是另一張
    #[test]
    fn splits_page_background_into_pictures() {
        let text = Rect::new(60.0, 10.0, 90.0, 20.0);
        let line = Rect::new(0.0, 50.0, 100.0, 51.0);
        let logo = [
            Rect::new(10.0, 10.0, 20.0, 45.0),
            Rect::new(30.0, 10.0, 40.0, 45.0),
        ];
        let stamp = Rect::new(10.0, 60.0, 30.0, 80.0);
        let image = page_image(&[text, line, logo[0], logo[1], stamp]);
        let mut canvas = Canvas::default();
        for clip in [
            Rect::new(0.0, 0.0, 100.0, 30.0),
            Rect::new(0.0, 30.0, 100.0, 100.0),
        ] {
            canvas.draw(&image, Affine::IDENTITY, PAGE, clip);
        }
        let pictures = canvas.into_pictures(&[text.inset(1.0)], &[line.inset(1.0)], |p| p.y < 50.0);
        assert_eq!(
            areas(&pictures),
            [[10.0, 10.0, 40.0, 45.0], [10.0, 60.0, 30.0, 80.0]]
        );
        let logo = image::load_from_memory(&pictures[0].data)
            .unwrap()
            .to_rgba8();
        let alphas = [logo.get_pixel(1, 1), logo.get_pixel(logo.width() / 2, 1)].map(|p| p.0[3]);
        assert_eq!(alphas, [255, 0]);
    }

    /// 上面沒有字的圖整張保留，白底也不去掉；超出裁切範圍的部分看不到
    #[test]
    fn keeps_plain_images_whole() {
        let image = page_image(&[Rect::new(10.0, 10.0, 20.0, 20.0)]);
        let mut canvas = Canvas::default();
        let clip = Rect::new(0.0, 0.0, 40.0, 30.0);
        canvas.draw(&image, Affine::IDENTITY, PAGE, clip);
        let pictures = canvas.into_pictures(&[Rect::new(60.0, 60.0, 70.0, 70.0)], &[], |_| 0);
        assert_eq!(areas(&pictures), [[0.0, 0.0, 40.0, 30.0]]);
        let image = image::load_from_memory(&pictures[0].data)
            .unwrap()
            .to_rgba8();
        assert!(image.pixels().all(|p| p.0[3] == 255));
    }
}
