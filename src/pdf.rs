//! 從 PDF 頁面取出文字與框線，座標單位為 pt、原點在左上角。

use hayro_interpret::font::{self, GlyphRun};
use hayro_interpret::hayro_cmap::BfString;
use hayro_interpret::hayro_syntax::page::Page;
use hayro_interpret::kurbo::{Affine, BezPath, PathEl, PathSeg, Point, Rect, Shape};
use hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, InterpreterSettings, Paint, SoftMask, interpret_page,
};

/// 比這更粗的是底色，不是框線
const MAX_LINE_WIDTH: f64 = 3.0;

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

/// 水平線或垂直線。水平線的 `pos` 是 y、`start..end` 是 x 範圍；垂直線相反。
#[derive(Clone, Copy, Debug)]
pub struct Line {
    pub pos: f64,
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Debug)]
pub struct Glyph {
    pub text: String,
    pub left: f64,
    pub right: f64,
    /// 字的垂直中心
    pub y: f64,
    pub size: f64,
}

#[derive(Default)]
pub struct PageContent {
    pub horizontal: Vec<Line>,
    pub vertical: Vec<Line>,
    pub glyphs: Vec<Glyph>,
}

pub fn read_page<'a>(page: &'a Page<'a>, cache: &'a InterpreterCache<'a>) -> PageContent {
    let (width, height) = page.render_dimensions();
    let transform = Affine::new(page.initial_transform(true).as_coeffs());
    let bounds = Rect::new(0.0, 0.0, width.into(), height.into());
    let settings = InterpreterSettings::default();
    let mut context = Context::new(transform, bounds, cache, page.xref(), settings);
    let mut content = PageContent::default();
    interpret_page(page, &mut context, &mut content);
    content
}

impl PageContent {
    fn add_line(&mut self, a: Point, b: Point) {
        let r = Rect::from_points(a, b);
        if r.height() <= 1.0 && r.width() > r.height() {
            self.horizontal.push(Line {
                pos: r.center().y,
                start: r.x0,
                end: r.x1,
            });
        } else if r.width() <= 1.0 && r.height() > r.width() {
            self.vertical.push(Line {
                pos: r.center().x,
                start: r.y0,
                end: r.y1,
            });
        }
    }

    /// 很多軟體用細長的填色矩形畫框線
    fn add_filled(&mut self, path: &BezPath) {
        for sub in path
            .elements()
            .chunk_by(|_, next| !matches!(next, PathEl::MoveTo(_)))
        {
            let r = sub.bounding_box();
            let c = r.center();
            if r.width().min(r.height()) > MAX_LINE_WIDTH {
                continue;
            }
            if r.width() > r.height() {
                self.add_line(Point::new(r.x0, c.y), Point::new(r.x1, c.y));
            } else {
                self.add_line(Point::new(c.x, r.y0), Point::new(c.x, r.y1));
            }
        }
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

/// 白色或全透明的線使用者看不到，不當框線
fn is_visible(paint: &Paint<'_>) -> bool {
    match paint {
        Paint::Color(color) => {
            let [r, g, b, a] = color.to_rgba().to_rgba8();
            a > 0 && r.min(g).min(b) < 250
        }
        Paint::Pattern(_) => true,
    }
}

impl<'a> Device<'a> for PageContent {
    fn draw_path(&mut self, path: &BezPath, props: DrawProps<'a>, mode: &DrawMode) {
        if !is_visible(&props.paint) {
            return;
        }
        let path = props.transform * path;
        if let DrawMode::Stroke(stroke) | DrawMode::FillAndStroke(_, stroke) = mode {
            let scale = props.transform.determinant().abs().sqrt();
            if f64::from(stroke.line_width) * scale <= MAX_LINE_WIDTH {
                for segment in path.segments() {
                    if let PathSeg::Line(line) = segment {
                        self.add_line(line.p0, line.p1);
                    }
                }
            }
        }
        if let DrawMode::Fill(_) | DrawMode::FillAndStroke(..) = mode {
            self.add_filled(&path);
        }
    }

    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        for glyph in run.glyphs() {
            let text = match glyph.as_unicode() {
                Some(BfString::Char(c)) => restore_radical(c).to_string(),
                Some(BfString::String(s)) => s.chars().map(restore_radical).collect(),
                None => char::REPLACEMENT_CHARACTER.to_string(),
            };
            // 字型座標以 1000 單位為一個字高
            let transform = props.transform * glyph.transform();
            let advance = match &**glyph {
                font::Glyph::Outline(g) => g.advance_width(),
                font::Glyph::Type3(g) => g.advance_width(),
            };
            let advance = f64::from(advance.unwrap_or(500.0));
            let origin = transform * Point::ZERO;
            let end = transform * Point::new(advance, 0.0);
            self.glyphs.push(Glyph {
                text,
                left: origin.x.min(end.x),
                right: origin.x.max(end.x),
                y: (transform * Point::new(advance / 2.0, 300.0)).y,
                size: (transform * Point::new(0.0, 1000.0)).distance(origin),
            });
        }
    }

    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn pop_clip(&mut self) {}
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
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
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
