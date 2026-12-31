//! 從 PDF 頁面取出文字、框線與底色，座標單位為 pt、原點在左上角。

use std::collections::HashMap;
use std::rc::Rc;

use hayro_interpret::font::{self, GlyphRun, OutlineFontData};
use hayro_interpret::hayro_cmap::BfString;
use hayro_interpret::hayro_syntax::page::Page;
use hayro_interpret::kurbo::{Affine, BezPath, PathEl, PathSeg, Point, Rect, Shape};
use hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, InterpreterSettings, Paint, SoftMask, interpret_page,
};

use skrifa::instance::{LocationRef, Size};
use skrifa::string::StringId;
use skrifa::{FontRef, MetadataProvider};

use crate::canvas::{self, Canvas};
use crate::image_lines::{self, ImageLine};
use crate::table::merge_lines;

/// 比這更粗的是底色，不是框線
const MAX_LINE_WIDTH: f64 = 3.0;

/// 圖片裡的框線可以粗一點
const MAX_IMAGE_LINE_WIDTH: f64 = 5.0;
/// 圖片裡比這短的線多半是筆畫，不是框線
const MIN_IMAGE_LINE_LENGTH: f64 = 10.0;

/// Excel 允許的字級範圍（pt）。只要有一個字超過上限，整個檔案都打不開
const MIN_FONT_SIZE: f64 = 1.0;
const MAX_FONT_SIZE: f64 = 409.0;

/// 部首字 U+2F00..=U+2FD5 依序對應的一般漢字
const KANGXI_RADICALS: &str = "一丨丶丿乙亅二亠人儿入八冂冖冫几凵刀力勹匕匚匸十卜卩厂厶又口囗土士夂夊夕大女子宀\
    寸小尢尸屮山巛工己巾干幺广廴廾弋弓彐彡彳心戈戶手支攴文斗斤方无日曰月木欠止歹殳毋\
    比毛氏气水火爪父爻爿片牙牛犬玄玉瓜瓦甘生用田疋疒癶白皮皿目矛矢石示禸禾穴立竹米糸\
    缶网羊羽老而耒耳聿肉臣自至臼舌舛舟艮色艸虍虫血行衣襾見角言谷豆豕豸貝赤走足身車辛\
    辰辵邑酉釆里金長門阜隶隹雨靑非面革韋韭音頁風飛食首香馬骨高髟鬥鬯鬲鬼魚鳥鹵鹿麥麻\
    黃黍黑黹黽鼎鼓鼠鼻齊齒龍龜龠";
/// 部首補充字與對應的一般漢字，兩字一組
const RADICAL_SUPPLEMENTS: &str = "⺃乚⺅亻⺉刂⺎兀⺏尣⺐尢⺒巳⺓幺⺔彑⺖忄⺘扌⺠民⺡氵⺢氺⺟母⺣灬⺦丬⺨犭⺭礻⺰纟⺹耂\
    ⺺肀⻀卝⻂衤⻃覀⻄西⻅见⻈讠⻉贝⻋车⻎辶⻐钅⻑長⻒镸⻓长⻔门⻙韦⻚页⻛风⻜飞⻠饣\
    ⻢马⻥鱼⻦鸟⻧卤⻪黾⻮齿⻯竜⻲亀⻳龟";

/// 0xRRGGBB
pub type Rgb = u32;
pub const BLACK: Rgb = 0x000000;

/// 水平線或垂直線。水平線的 `pos` 是 y、`start..end` 是 x 範圍；垂直線相反。
#[derive(Clone, Copy, Debug)]
pub struct Line {
    pub pos: f64,
    pub start: f64,
    pub end: f64,
    pub width: f64,
    pub color: Rgb,
}

#[derive(Debug, PartialEq)]
pub struct Font {
    /// 字型名稱，查不到時為 `None`
    pub family: Option<String>,
    pub is_bold: bool,
    /// 一個空白有幾個字高寬
    pub space_width: f64,
}

impl Default for Font {
    fn default() -> Self {
        Self {
            family: None,
            is_bold: false,
            space_width: 0.28,
        }
    }
}

/// 文字的外觀
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    pub color: Rgb,
    /// 字級，以 0.5 pt 為單位
    pub size: f64,
    pub font: Rc<Font>,
}

#[derive(Clone, Debug)]
pub struct Glyph {
    pub text: String,
    pub left: f64,
    pub right: f64,
    /// 字的垂直中心
    pub y: f64,
    pub size: f64,
    pub color: Rgb,
    pub font: Rc<Font>,
    /// 連續好幾個空白之一。多半是排版用的，可能疊在別的字上面，不能當成字和字之間的空白。
    pub is_filler: bool,
}

impl Glyph {
    pub fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }

    pub fn center(&self) -> Point {
        Point::new((self.left + self.right) / 2.0, self.y)
    }

    pub fn area(&self) -> Rect {
        let half_height = self.size / 2.0;
        Rect::new(
            self.left,
            self.y - half_height,
            self.right,
            self.y + half_height,
        )
    }

    pub fn style(&self) -> TextStyle {
        TextStyle {
            color: self.color,
            size: ((self.size * 2.0).round() / 2.0).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE),
            font: self.font.clone(),
        }
    }

    /// 這個範圍是否整個落在字裡，邊緣留一點餘裕
    fn covers(&self, area: Rect) -> bool {
        let margin = self.size * 0.1;
        !self.is_blank() && self.area().inflate(margin, margin).contains_rect(area)
    }
}

#[derive(Default)]
pub struct PageContent {
    pub horizontal: Vec<Line>,
    pub vertical: Vec<Line>,
    pub glyphs: Vec<Glyph>,
    /// 底色，後畫的蓋住先畫的
    pub fills: Vec<(Rect, Rgb)>,
    /// 整頁的範圍
    pub page: Rect,
    /// 畫在頁面上的圖片
    pub canvas: Canvas,
    /// 圖片裡的直線，不一定是框線
    pub image_lines: Vec<ImageLine>,
    /// 框線是否來自圖片
    pub has_image_borders: bool,
    /// 目前生效的裁切範圍，每層都已和外層取交集
    clips: Vec<Rect>,
    /// 讀過的字型，以字型檔的識別碼為索引
    fonts: HashMap<u128, Rc<Font>>,
}

pub fn read_page<'a>(page: &'a Page<'a>, cache: &'a InterpreterCache<'a>) -> PageContent {
    let (width, height) = page.render_dimensions();
    let transform = Affine::new(page.initial_transform(true).as_coeffs());
    let bounds = Rect::new(0.0, 0.0, width.into(), height.into());
    let settings = InterpreterSettings::default();
    let mut context = Context::new(transform, bounds, cache, page.xref(), settings);
    let mut content = PageContent {
        page: bounds,
        ..Default::default()
    };
    interpret_page(page, &mut context, &mut content);
    content
}

impl PageContent {
    /// 把圖片裡的線也當成框線。照片裡的線條可能混進來，所以只用在沒有一般框線的頁面。
    pub fn use_image_borders(&mut self) {
        self.has_image_borders = true;
        for line in std::mem::take(&mut self.image_lines) {
            self.add_line(line.from, line.to, line.width, line.color);
            self.image_lines.push(line);
        }
        // 被切到不同圖片的線要先接起來，才知道夠不夠長
        for lines in [&mut self.horizontal, &mut self.vertical] {
            *lines = merge_lines(lines);
            lines.retain(|l| l.end - l.start >= MIN_IMAGE_LINE_LENGTH);
        }
        // 圖片裡也有同樣的字時，大字的筆畫不是框線
        let is_stroke = |area: Rect| self.glyphs.iter().any(|g| g.covers(area));
        self.horizontal
            .retain(|l| !is_stroke(Rect::new(l.start, l.pos, l.end, l.pos)));
        self.vertical
            .retain(|l| !is_stroke(Rect::new(l.pos, l.start, l.pos, l.end)));
    }

    fn add_line(&mut self, a: Point, b: Point, width: f64, color: Rgb) {
        let r = Rect::from_points(a, b);
        if r.height() <= 1.0 && r.width() > r.height() {
            self.horizontal.push(Line {
                pos: r.center().y,
                start: r.x0,
                end: r.x1,
                width,
                color,
            });
        } else if r.width() <= 1.0 && r.height() > r.width() {
            self.vertical.push(Line {
                pos: r.center().x,
                start: r.y0,
                end: r.y1,
                width,
                color,
            });
        }
    }

    /// 很多軟體用細長的填色矩形畫框線
    fn add_filled(&mut self, path: &BezPath, color: Rgb) {
        for sub in path
            .elements()
            .chunk_by(|_, next| !matches!(next, PathEl::MoveTo(_)))
        {
            let r = sub.bounding_box();
            let c = r.center();
            let width = r.width().min(r.height());
            if width > MAX_LINE_WIDTH {
                continue;
            }
            let (from, to) = if r.width() > r.height() {
                (Point::new(r.x0, c.y), Point::new(r.x1, c.y))
            } else {
                (Point::new(c.x, r.y0), Point::new(c.x, r.y1))
            };
            self.add_line(from, to, width, color);
        }
    }

    /// 記下當底色用的矩形，白色也要記，因為會蓋住下面的顏色
    fn add_background(&mut self, path: &BezPath, color: Rgb) {
        let rects: Vec<Rect> = path
            .elements()
            .chunk_by(|_, next| !matches!(next, PathEl::MoveTo(_)))
            .filter_map(|sub| {
                let r = sub.bounding_box();
                let is_rect = sub.area().abs() >= r.area() * 0.95;
                (is_rect && r.width().min(r.height()) > MAX_LINE_WIDTH).then_some(r)
            })
            .collect();
        // 用內外兩個矩形畫成的空心框不是底色
        if let [a, b] = rects[..]
            && a.contains(b.center())
            && b.contains(a.center())
        {
            return;
        }
        for mut rect in rects {
            if let Some(clip) = self.clips.last() {
                rect = rect.intersect(*clip);
            }
            if rect.area() > 0.0 {
                self.fills.push((rect, color));
            }
        }
    }
}

/// 從 PDF 內嵌的字型檔讀出名稱和粗細。
fn read_font(data: &OutlineFontData) -> Font {
    let font = FontRef::new((*data.data).as_ref()).ok();
    let family = font.as_ref().and_then(|font| {
        let names = font.localized_strings(StringId::FAMILY_NAME);
        Some(names.english_or_first()?.to_string())
    });
    let space_width = font.as_ref().and_then(|font| {
        let metrics = font.glyph_metrics(Size::new(1.0), LocationRef::default());
        metrics.advance_width(font.charmap().map(' ')?)
    });
    let weight = font.map_or(0.0, |font| font.attributes().weight.value());
    let name = data.postscript_name.as_deref().unwrap_or_default();
    Font {
        family: family.filter(|name| !name.trim().is_empty()),
        is_bold: weight >= 600.0
            || data.weight.is_some_and(|weight| weight >= 600)
            || name.contains("Bold"),
        space_width: space_width
            .map(f64::from)
            .filter(|width| (0.1..=1.0).contains(width))
            .unwrap_or(Font::default().space_width),
    }
}

/// Edge、Chrome 產生的 PDF 會把「一、長」等字標成外觀相同的部首字，
/// 不還原的話在 Excel 裡搜尋不到。
fn restore_radical(c: char) -> char {
    match c {
        '\u{2F00}'..='\u{2FD5}' => KANGXI_RADICALS.chars().nth(c as usize - 0x2F00),
        '\u{2E80}'..='\u{2EFF}' => RADICAL_SUPPLEMENTS
            .chars()
            .step_by(2)
            .position(|radical| radical == c)
            .and_then(|i| RADICAL_SUPPLEMENTS.chars().nth(i * 2 + 1)),
        _ => None,
    }
    .unwrap_or(c)
}

/// 顏色與不透明度（0–255）；圖樣無法換算，當成黑色。
fn rgba(paint: &Paint<'_>) -> [u32; 4] {
    match paint {
        Paint::Color(color) => color.to_rgba().to_rgba8().map(u32::from),
        _ => [0, 0, 0, 255],
    }
}

/// 換算成印在白紙上看到的顏色；全透明回傳 `None`。
pub fn visible_color(paint: &Paint<'_>) -> Option<Rgb> {
    let [r, g, b, a] = rgba(paint);
    let on_white = |c: u32| (c * a + 255 * (255 - a) + 127) / 255;
    (a > 0).then(|| on_white(r) << 16 | on_white(g) << 8 | on_white(b))
}

pub fn is_white(color: Rgb) -> bool {
    color.to_be_bytes()[1..].iter().all(|&c| c >= 250)
}

impl<'a> Device<'a> for PageContent {
    fn draw_path(&mut self, path: &BezPath, props: DrawProps<'a>, mode: &DrawMode) {
        let Some(color) = visible_color(&props.paint) else {
            return;
        };
        let path = props.transform * path;
        let is_fill = matches!(mode, DrawMode::Fill(_) | DrawMode::FillAndStroke(..));
        if is_fill && matches!(props.paint, Paint::Color(_)) {
            self.add_background(&path, color);
        }
        // 白色的線使用者看不到，不當框線
        if is_white(color) {
            return;
        }
        if let DrawMode::Stroke(stroke) | DrawMode::FillAndStroke(_, stroke) = mode {
            let scale = props.transform.determinant().abs().sqrt();
            let width = f64::from(stroke.line_width) * scale;
            if width <= MAX_LINE_WIDTH {
                for segment in path.segments() {
                    if let PathSeg::Line(line) = segment {
                        self.add_line(line.p0, line.p1, width, color);
                    }
                }
            }
        }
        if is_fill {
            self.add_filled(&path, color);
        }
    }

    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        // 蓋在圖片上的透明文字，仍記錄著原本的顏色
        let color = visible_color(&props.paint).unwrap_or_else(|| {
            let [r, g, b, _] = rgba(&props.paint);
            r << 16 | g << 8 | b
        });
        for glyph in run.glyphs() {
            let text = match glyph.as_unicode() {
                Some(BfString::Char(c)) => restore_radical(c).to_string(),
                Some(BfString::String(s)) => s.chars().map(restore_radical).collect(),
                None => char::REPLACEMENT_CHARACTER.to_string(),
            };
            // 字型座標以 1000 單位為一個字高
            let transform = props.transform * glyph.transform();
            let (advance, font) = match &**glyph {
                font::Glyph::Outline(g) => (g.advance_width(), g.font_data()),
                font::Glyph::Type3(g) => (g.advance_width(), None),
            };
            let font = font.map_or_else(Rc::default, |data| {
                let font = self.fonts.entry(data.cache_key);
                font.or_insert_with(|| Rc::new(read_font(&data))).clone()
            });
            let advance = f64::from(advance.unwrap_or(500.0));
            let origin = transform * Point::ZERO;
            let end = transform * Point::new(advance, 0.0);
            let mut is_filler = false;
            if text.trim().is_empty()
                && let Some(last) = self.glyphs.last_mut()
                && last.is_blank()
            {
                last.is_filler = true;
                is_filler = true;
            }
            self.glyphs.push(Glyph {
                text,
                left: origin.x.min(end.x),
                right: origin.x.max(end.x),
                y: (transform * Point::new(advance / 2.0, 300.0)).y,
                size: (transform * Point::new(0.0, 1000.0)).distance(origin),
                color,
                font,
                is_filler,
            });
        }
    }

    fn push_clip_path(&mut self, clip: &ClipPath) {
        let bounds = clip.path.bounding_box();
        let clip = self.clips.last().map_or(bounds, |c| c.intersect(bounds));
        self.clips.push(clip);
    }
    fn pop_clip(&mut self) {
        self.clips.pop();
    }
    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }
    fn pop_transparency_group(&mut self) {}
    fn draw_image(&mut self, image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        let Some((image, scale)) = canvas::decode(&image) else {
            return;
        };
        let transform = props.transform * scale;
        self.image_lines.extend(image_lines::find(
            &image,
            transform,
            MAX_IMAGE_LINE_WIDTH,
            MIN_IMAGE_LINE_LENGTH,
        ));
        let clip = self.clips.last().copied().unwrap_or(self.page);
        self.canvas.draw(&image, transform, self.page, clip);
    }
}

#[cfg(test)]
mod tests {
    use super::restore_radical;

    #[test]
    fn restores_radicals_only() {
        let restored: String = "⼀⾦⻑⻄⺠一金A".chars().map(restore_radical).collect();
        assert_eq!(restored, "一金長西民一金A");
    }
}
