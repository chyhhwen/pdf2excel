//! 從圖片中找出框線。「Microsoft Print to PDF」等虛擬印表機常把整頁畫面壓成圖，只另外留下文字。

use hayro_interpret::kurbo::{Affine, Point, Rect};
use image::RgbaImage;

use crate::canvas::on_white;
use crate::pdf::Rgb;

/// 亮度低於此值的像素視為線的一部分。兩種都試：高的抓得到淺灰色的線，低的分得出灰底上的黑線。
const MAX_LUMAS: [u8; 2] = [200, 100];

/// 圖片中的一條水平線或垂直線
pub struct ImageLine {
    pub from: Point,
    pub to: Point,
    pub width: f64,
    pub color: Rgb,
}

impl ImageLine {
    /// 在頁面上的範圍，包含線的粗細
    pub fn area(&self) -> Rect {
        Rect::from_points(self.from, self.to).inflate(self.width / 2.0, self.width / 2.0)
    }
}

/// 找出圖片中不粗於 `max_width`、不短於 `min_length`（pt）的水平線與垂直線。
///
/// 印表機會把一頁切成好幾張圖，碰到圖片邊緣的線可能只是一小段，所以不限長度，由呼叫端接起來再篩選。
pub fn find(
    image: &RgbaImage,
    transform: Affine,
    max_width: f64,
    min_length: f64,
) -> Vec<ImageLine> {
    let [a, b, c, d, ..] = transform.as_coeffs();
    let (x_size, y_size) = (a.hypot(b), c.hypot(d));

    let (width, height) = (image.width() as usize, image.height() as usize);
    let rows: Vec<u8> = image.pixels().map(|p| luma(on_white(p))).collect();
    // 行列對調後，垂直線就能用同樣的方法找
    let mut columns = vec![0; rows.len()];
    for (y, row) in rows.chunks_exact(width).enumerate() {
        for (x, &value) in row.iter().enumerate() {
            columns[x * height + y] = value;
        }
    }

    // 線的邊緣可能因反鋸齒而變淡，取最深的顏色
    let darkest = |positions: &mut dyn Iterator<Item = (usize, usize)>| {
        let colors = positions.map(|(x, y)| on_white(image.get_pixel(x as u32, y as u32)));
        let [r, g, b] = colors.min_by_key(|&color| luma(color)).unwrap_or_default();
        u32::from_be_bytes([0, r, g, b])
    };
    let mut lines = Vec::new();
    for max_luma in MAX_LUMAS {
        for band in find_bands(&rows, width, max_luma, min_length / x_size) {
            let line_width = band.thickness() * y_size;
            if line_width <= max_width {
                let (x, y) = (band.middle(), band.center());
                lines.push(ImageLine {
                    from: transform * Point::new(band.start as f64, y),
                    to: transform * Point::new(band.end as f64, y),
                    width: line_width,
                    color: darkest(&mut (band.first..=band.last).map(|y| (x, y))),
                });
            }
        }
        for band in find_bands(&columns, height, max_luma, min_length / y_size) {
            let line_width = band.thickness() * x_size;
            if line_width <= max_width {
                let (x, y) = (band.center(), band.middle());
                lines.push(ImageLine {
                    from: transform * Point::new(x, band.start as f64),
                    to: transform * Point::new(x, band.end as f64),
                    width: line_width,
                    color: darkest(&mut (band.first..=band.last).map(|x| (x, y))),
                });
            }
        }
    }
    lines
}

fn luma(color: [u8; 3]) -> u8 {
    let [r, g, b] = color.map(u32::from);
    ((r * 299 + g * 587 + b * 114) / 1000) as u8
}

/// 連續幾列都有、左右範圍重疊的深色像素；`end` 不含在內，`last` 含在內。
#[derive(Clone, Copy, Debug, PartialEq)]
struct Band {
    start: usize,
    end: usize,
    first: usize,
    last: usize,
    /// 不夠長、只因碰到圖片邊緣才留下的片段。不和夠長的線合併，
    /// 否則貼著邊緣的外框會和與它垂直的線黏成一大塊。
    is_fragment: bool,
}

impl Band {
    fn thickness(&self) -> f64 {
        (self.last - self.first + 1) as f64
    }
    /// 線長的中點
    fn middle(&self) -> usize {
        (self.start + self.end) / 2
    }
    /// 線寬的中心
    fn center(&self) -> f64 {
        (self.first + self.last + 1) as f64 / 2.0
    }
}

/// 找出每列中連續 `min_length` 以上（或碰到左右邊緣）的深色像素，上下相鄰的併成一條。
fn find_bands(lumas: &[u8], width: usize, max_luma: u8, min_length: f64) -> Vec<Band> {
    let mut done = Vec::new();
    let mut open: Vec<Band> = Vec::new();
    for (y, row) in lumas.chunks_exact(width).enumerate() {
        let mut end = 0;
        for run in row.chunk_by(|a, b| (*a < max_luma) == (*b < max_luma)) {
            let start = end;
            end += run.len();
            let at_edge = start == 0 || end == width;
            let is_fragment = (run.len() as f64) < min_length;
            if run[0] >= max_luma || (is_fragment && !at_edge) {
                continue;
            }
            let mut band = Band {
                start,
                end,
                first: y,
                last: y,
                is_fragment,
            };
            open.retain(|other| {
                let touches =
                    other.is_fragment == is_fragment && other.start < end && other.end > start;
                if touches {
                    band.start = band.start.min(other.start);
                    band.end = band.end.max(other.end);
                    band.first = band.first.min(other.first);
                }
                !touches
            });
            open.push(band);
        }
        open.retain(|band| {
            if band.last < y {
                done.push(*band);
            }
            band.last == y
        });
    }
    done.append(&mut open);
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_join_rows_and_skip_short_runs() {
        let rows = [
            "..####....",
            "..#####...",
            "..........",
            ".##.......",
            "##......##",
        ];
        let lumas: Vec<u8> = rows.concat().bytes().map(|b| (b == b'.').into()).collect();
        let band = |start, end, first, last, is_fragment| Band {
            start,
            end,
            first,
            last,
            is_fragment,
        };
        assert_eq!(
            find_bands(&lumas, 10, 1, 4.0),
            [
                band(2, 7, 0, 1, false),
                band(0, 2, 4, 4, true),
                band(8, 10, 4, 4, true)
            ]
        );
    }
}
