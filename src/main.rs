// 不要跳出主控台視窗
#![windows_subsystem = "windows"]

mod canvas;
mod convert;
mod image_lines;
mod layout;
mod pdf;
mod table;

use std::panic::catch_unwind;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use convert::{Summary, convert};
use eframe::egui;

type ConvertResult = Result<Summary, String>;

struct App {
    jobs: Vec<(PathBuf, Option<ConvertResult>)>,
    to_worker: Sender<(usize, PathBuf)>,
    from_worker: Receiver<(usize, ConvertResult)>,
}

fn main() -> eframe::Result {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))
        .expect("內建圖示是有效的 PNG");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([560.0, 420.0])
            .with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(
        "PDF 轉 Excel",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc.egui_ctx.clone())))),
    )
}

impl App {
    fn new(ctx: egui::Context) -> Self {
        let (to_worker, inbox) = channel::<(usize, PathBuf)>();
        let (outbox, from_worker) = channel();
        // 在背景逐一轉檔，視窗才不會卡住
        thread::spawn(move || {
            for (id, path) in inbox {
                let result = catch_unwind(|| convert(&path))
                    .unwrap_or_else(|_| Err("PDF 內容無法解析".into()));
                if outbox.send((id, result)).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        Self {
            jobs: Vec::new(),
            to_worker,
            from_worker,
        }
    }

    fn add(&mut self, path: PathBuf) {
        let is_pdf = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
        let result = if !is_pdf {
            Some(Err("不是 PDF 檔".into()))
        } else if self
            .to_worker
            .send((self.jobs.len(), path.clone()))
            .is_err()
        {
            Some(Err("轉檔程序已停止，請重新開啟程式".into()))
        } else {
            None
        };
        self.jobs.push((path, result));
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        while let Ok((id, result)) = self.from_worker.try_recv() {
            self.jobs[id].1 = Some(result);
        }
        let (dropped, hovering) = ui.input(|i| {
            let dropped: Vec<_> = i
                .raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect();
            (dropped, !i.raw.hovered_files.is_empty())
        });
        for path in dropped {
            self.add(path);
        }

        egui::CentralPanel::default().show(ui, |ui| {
            let label = if hovering {
                "放開滑鼠開始轉檔"
            } else {
                "把 PDF 拖到這裡，或按一下選擇檔案"
            };
            let button = egui::Button::new(egui::RichText::new(label).size(20.0))
                .min_size(egui::vec2(ui.available_width(), 140.0));
            if ui.add(button).clicked()
                && let Some(paths) = rfd::FileDialog::new()
                    .add_filter("PDF", &["pdf"])
                    .pick_files()
            {
                paths.into_iter().for_each(|path| self.add(path));
            }
            ui.label("Excel 會存在 PDF 旁邊，不會覆蓋舊檔。不支援掃描檔。");
            ui.separator();
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| {
                    for (path, result) in self.jobs.iter().rev() {
                        show_job(ui, path, result.as_ref());
                    }
                });
        });
    }
}

fn show_job(ui: &mut egui::Ui, path: &std::path::Path, result: Option<&ConvertResult>) {
    let name = |p: &std::path::Path| {
        p.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    ui.strong(name(path));
    match result {
        None => {
            ui.label("轉檔中…");
        }
        Some(Err(message)) => {
            ui.colored_label(ui.visuals().error_fg_color, format!("失敗：{message}"));
        }
        Some(Ok(summary)) => {
            let tables = match summary.tables {
                0 => "沒有框線表格，只照原版面輸出".into(),
                count => format!("{count} 張表格"),
            };
            ui.label(format!("完成：{tables} → {}", name(&summary.output)));
            if summary.tables > 0 && !summary.pages_without_table.is_empty() {
                let pages: Vec<_> = summary
                    .pages_without_table
                    .iter()
                    .map(usize::to_string)
                    .collect();
                let message = format!("注意：第 {} 頁沒有抓到表格", pages.join("、"));
                ui.colored_label(ui.visuals().warn_fg_color, message);
            }
            if summary.has_unreadable_text {
                let message = "注意：有些字無法辨識，在 Excel 裡顯示為 �";
                ui.colored_label(ui.visuals().warn_fg_color, message);
            }
        }
    }
    ui.add_space(8.0);
}
