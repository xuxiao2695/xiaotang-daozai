//! 置物架的本机识别、待办预览与文字处理。

mod api;
use api::Action;
pub(crate) use api::ShelfApi;

use crate::{
    app::{App, Cmd, TODO_PAGE},
    paint::{capsule, Card, H},
    theme::{self, W},
    tr,
};
use chrono::{Datelike, Local, NaiveDate, NaiveDateTime};
use regex::Regex;
use std::{
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Weak},
    time::{Duration, Instant},
};
use windows::{
    core::{Result as WinResult, HSTRING},
    Data::Pdf::{PdfDocument, PdfPageRenderOptions},
    Graphics::Imaging::{BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat},
    Media::Ocr::OcrEngine,
    Storage::{FileAccessMode, StorageFile, Streams::InMemoryRandomAccessStream},
    Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
};

#[derive(Default)]
pub(crate) enum SmartShelf {
    #[default]
    Idle,
    Working {
        result: mpsc::Receiver<SmartShelf>,
        _active: Arc<()>,
        start: Instant,
        tab: usize,
        action: Option<Action>,
    },
    Confirm {
        action: Action,
        text: String,
    },
    Output {
        action: Action,
        text: String,
        offsets: Vec<usize>,
    },
    Review {
        text: String,
        title: String,
        due: Option<String>,
        path: Option<PathBuf>,
    },
    Summary {
        lines: Vec<String>,
        pages: u32,
    },
    Error(usize, &'static str),
}

fn appointment(text: &str, now: NaiveDateTime) -> (String, Option<String>) {
    // 截图里常有手机状态栏的时间，优先取带日期、开场或相对时间的一行。
    // OCR 合并空格后，「12-20 时间」中的「20时」不是时刻。
    let time = Regex::new(r"(?:^|[^0-9])([0-9]{1,2})(?:[:：]([0-9]{2})|[点时](半|[0-9]{1,2})|点|时(?:$|[^间]))").unwrap();
    // Windows 中文 OCR 可能把日期分隔符「-」读成「一」，也会拆开时分两位数。
    // 保留「日期：12-20」，不把 14:05-15:00 中间的 05-15 当成月日。
    let date = Regex::new(
        r"(?:^|[^0-9:：点时])[:：]?(?:(20[0-9]{2})[年./一-])?([0-9]{1,2})[月./一-]([0-9]{1,2})(?:$|[^0-9:：])",
    )
    .unwrap();
    let lines: Vec<_> = text
        .lines()
        .map(|s| {
            let mut out = String::new();
            let mut gap = false;
            for part in s.split_whitespace() {
                if gap && part.as_bytes()[0].is_ascii_alphanumeric() {
                    out.push(' ');
                }
                gap = part
                    .as_bytes()
                    .last()
                    .is_some_and(|ch| ch.is_ascii_alphabetic() || ch.is_ascii_digit() && part.len() > 1);
                out.push_str(part);
            }
            out
        })
        .filter(|s| !s.is_empty())
        .collect();
    let score = |s: &str| {
        let specific = [
            "开场", "放映", "出发", "明天", "后天", "今天", "上午", "下午", "晚上", "明晚", "今晚", "会议",
            "开会", "集合", "交稿",
        ];
        4 * u8::from(date.is_match(s))
            + 2 * u8::from(specific.iter().any(|word| s.contains(word)))
            + u8::from(s.chars().count() > 6)
    };
    let clock_line = lines.iter().filter(|s| time.is_match(s)).max_by_key(|s| score(s));
    let title = if text.contains('《') && text.contains('》') {
        text.split_once('《').and_then(|(_, s)| s.split_once('》')).map(|(name, _)| format!("《{name}》"))
    } else {
        None
    }
    .unwrap_or_else(|| {
        let best = lines.iter().max_by_key(|s| score(s)).filter(|s| score(s) > 0);
        best.map(|s| s.to_string()).unwrap_or_else(|| text.trim().lines().next().unwrap_or_default().to_owned())
    });
    let title = lines.iter().find(|s| s.contains("电影票") && s.chars().count() > 3).unwrap_or(&title);
    let mut short = title.replace(['\n', '\r'], " ");
    if let Some(place) = lines
        .iter()
        .find(|s| ["影城", "影院", "电影院"].iter().any(|word| s.contains(word)) && !short.contains(*s))
    {
        short.push_str(" · ");
        short.push_str(place);
    }
    let guess = || {
        let line = clock_line?;
        let parts = time.captures(line)?;
        let mut hour = parts[1].parse::<u32>().ok()?;
        let minute = match parts.get(2).or_else(|| parts.get(3)).map(|s| s.as_str()) {
            None => 0,
            Some("半") => 30,
            Some(m) => m.parse().ok()?,
        };
        if hour < 12 && ["下午", "晚上", "今晚", "明晚", "傍晚"].iter().any(|s| line.contains(s)) {
            hour += 12;
        }
        if hour == 12 && line.contains("凌晨") {
            hour = 0;
        }
        let today = now.date();
        let day = if let Some(m) = date.captures(line).or_else(|| lines.iter().find_map(|s| date.captures(s))) {
            let year = m.get(1).map(|v| v.as_str().parse::<i32>()).transpose().ok()?.unwrap_or(today.year());
            let month = m[2].parse().ok()?;
            let day = m[3].parse().ok()?;
            let year = year + i32::from(m.get(1).is_none() && (month, day) < (today.month(), today.day()));
            NaiveDate::from_ymd_opt(year, month, day)?
        } else if line.contains("后天") {
            today.succ_opt()?.succ_opt()?
        } else if line.contains("明天") || line.contains("明晚") {
            today.succ_opt()?
        } else {
            today
        };
        let at = day.and_hms_opt(hour, minute, 0)?;
        (at > now).then(|| at.format("%Y-%m-%d %H:%M").to_string())
    };
    (short.chars().take(96).collect(), guess())
}

fn abstract_lines(text: &str) -> Vec<String> {
    // 本机摘句，不把文档或截图交给远端模型。
    let normalized = Regex::new(r"(\p{Han}) +").unwrap().replace_all(text, "$1");
    let text = normalized.replace(". ", ".\n");
    let mut sentences: Vec<_> = text
        .split_inclusive(['。', '！', '？', '!', '?', '\n'])
        .map(str::trim)
        .filter(|s| s.chars().count() >= 8)
        .enumerate()
        .map(|(i, s)| {
            let score =
                ["摘要", "结论", "结果", "建议", "因此", "预计", "关键", "summary", "conclusion", "result"]
                    .iter()
                    .filter(|w| s.contains(*w))
                    .count()
                    * 5
                    + usize::from(s.chars().any(|ch| ch.is_ascii_digit()));
            (i, s, score)
        })
        .collect();
    sentences.sort_by_key(|p| std::cmp::Reverse(p.2));
    let mut best = Vec::new();
    for (i, s, _) in sentences {
        if !best.iter().any(|(_, prev)| *prev == s) {
            best.push((i, s));
        }
        if best.len() == 3 {
            break;
        }
    }
    best.sort_by_key(|p| p.0);
    best.into_iter().map(|(_, s)| s.chars().take(320).collect()).collect()
}

fn ocr(engine: &OcrEngine, decoder: BitmapDecoder) -> WinResult<String> {
    let max = OcrEngine::MaxImageDimension()?.min(4096);
    if decoder.PixelWidth()? > max || decoder.PixelHeight()? > max {
        return Err(windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG));
    }
    let bitmap = decoder
        .GetSoftwareBitmapConvertedAsync(BitmapPixelFormat::Bgra8, BitmapAlphaMode::Premultiplied)?
        .get()?;
    let lines = engine.RecognizeAsync(&bitmap)?.get()?.Lines()?;
    let mut result = String::new();
    for i in 0..lines.Size()? {
        let line = lines.GetAt(i)?.Text()?.to_string_lossy();
        result.push_str(&line);
        result.push('\n');
        if result.len() >= 32 * 1024 {
            break;
        }
    }
    Ok(result)
}

const PDF_SAMPLE: u32 = 6;
#[derive(serde::Serialize, serde::Deserialize)]
enum Reading {
    Image(String),
    Pdf(Vec<String>, u32),
    MissingLanguage,
    NoText,
    TooLarge,
    Invalid,
    Failed,
}

fn read_file(path: &Path) -> WinResult<Reading> {
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() && m.len() > 64 * 1024 * 1024 => return Ok(Reading::TooLarge),
        Ok(m) if m.is_file() => {}
        _ => return Ok(Reading::Invalid),
    }
    unsafe {
        RoInitialize(RO_INIT_MULTITHREADED)?;
    }
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe {
                RoUninitialize();
            }
        }
    }
    let _apartment = Apartment;
    let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() else {
        return Ok(Reading::MissingLanguage);
    };
    // WinRT 不接受相对路径和正斜杠。转换为完整的 Windows 路径，不解析目录联接。
    let absolute = std::path::absolute(path)
        .map_err(|_| windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG))?;
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(absolute.as_os_str()))?.get()?;
    if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("pdf")) {
        let document = PdfDocument::LoadFromFileAsync(&file)?.get()?;
        let pages = document.PageCount()?;
        let mut text = String::new();
        for i in 0..pages.min(PDF_SAMPLE) {
            let index = if pages <= PDF_SAMPLE { i } else { i * (pages - 1) / (PDF_SAMPLE - 1) };
            let page = document.GetPage(index)?;
            let stream = InMemoryRandomAccessStream::new()?;
            let opts = PdfPageRenderOptions::new()?;
            let size = page.Size()?;
            let ratio = 1800.0 / size.Width.max(size.Height).max(1.0);
            opts.SetDestinationWidth((size.Width * ratio) as u32)?;
            opts.SetDestinationHeight((size.Height * ratio) as u32)?;
            page.RenderWithOptionsToStreamAsync(&stream, &opts)?.get()?;
            page.Close()?;
            stream.Seek(0)?;
            text.push_str(&ocr(&engine, BitmapDecoder::CreateAsync(&stream)?.get()?)?);
        }
        let lines = abstract_lines(&text);
        if !lines.is_empty() {
            return Ok(Reading::Pdf(lines, pages));
        }
    } else {
        let stream = file.OpenAsync(FileAccessMode::Read)?.get()?;
        let text = ocr(&engine, BitmapDecoder::CreateAsync(&stream)?.get()?)?;
        if !text.trim().is_empty() {
            return Ok(Reading::Image(text));
        }
    }
    Ok(Reading::NoText)
}

/// 仅由识别子进程执行。用管道返回单份结果，不在磁盘中暂存识别出的文字。
pub fn run_shelf_reader(path: &Path) {
    use std::io::Write;
    let result = read_file(path).unwrap_or_else(|err| {
        if err.code() == windows::Win32::Foundation::E_INVALIDARG {
            Reading::Invalid
        } else {
            Reading::Failed
        }
    });
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "\n{}", serde_json::to_string(&result).unwrap());
    let _ = stdout.flush();
}

/// 部分 Windows 语言组件在卸载时长时间占用 CPU。单独加载，结果返回后限时回收。
fn read_isolated(path: &Path, active: &Weak<()>) -> std::io::Result<Reading> {
    use std::{
        io::{BufRead, BufReader, Read},
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    let mut command = Command::new(std::env::current_exe()?);
    #[cfg(not(test))]
    command.arg("--shelf-read").arg(path);
    #[cfg(test)]
    command
        .args(["--exact", "shelf_smart::tests::reader_child", "--ignored", "--nocapture"])
        .env("DAOZAI_READER_TEST_FILE", path);
    let mut child = command
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = child.stdout.take().unwrap();
    let (send, recv) = mpsc::sync_channel(1);
    let started = Instant::now();
    let reader = std::thread::Builder::new().name("shelf-result".into()).spawn(move || {
        let mut lines = BufReader::new(stdout.take(256 * 1024)).lines().map_while(Result::ok);
        if let Some(value) = lines.find_map(|line| serde_json::from_str::<Reading>(&line).ok()) {
            let _ = send.send(value);
        }
    });
    let mut result = Reading::Failed;
    while reader.is_ok() && active.strong_count() > 0 && started.elapsed() < Duration::from_secs(29) {
        match recv.recv_timeout(Duration::from_millis(100)) {
            Ok(value) => {
                result = value;
                break;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    if !matches!(child.try_wait(), Ok(Some(_))) {
        std::thread::sleep(Duration::from_millis(100));
        if !matches!(child.try_wait(), Ok(Some(_))) {
            let _ = child.kill();
        }
    }
    let _ = child.wait();
    Ok(result)
}

fn recognize(path: &Path, active: &Weak<()>) -> SmartShelf {
    match read_isolated(path, active).unwrap_or(Reading::Failed) {
        Reading::Image(text) => {
            let (title, due) = appointment(&text, Local::now().naive_local());
            SmartShelf::Review { text, title, due, path: Some(path.to_owned()) }
        }
        Reading::Pdf(lines, pages) => SmartShelf::Summary { lines, pages },
        Reading::MissingLanguage => SmartShelf::Error(0, tr!(
            "请在 Windows 语言设置中安装文字识别组件",
            "Install OCR in Windows language settings."
        )),
        Reading::NoText => SmartShelf::Error(0, tr!(
            "没有识别出足够的文字，请检查清晰度和系统语言",
            "No readable text. Check image quality and language."
        )),
        Reading::TooLarge => SmartShelf::Error(0, tr!(
            "文件超过 64 MB，请先缩小或拆分",
            "Reduce the file to 64 MB or less."
        )),
        Reading::Invalid => {
            SmartShelf::Error(0, tr!("文件过大或格式不支持，请缩小文件后再试", "Try a smaller file or PNG."))
        }
        Reading::Failed => SmartShelf::Error(0, tr!(
            "无法读取，请检查原件位置、格式或是否加密",
            "Check the file location, format and encryption."
        )),
    }
}

impl SmartShelf {
    fn start(
        ctx: &eframe::egui::Context,
        tab: usize,
        action: Option<Action>,
        job: impl FnOnce(&Weak<()>) -> Self + Send + 'static,
    ) -> Self {
        let (sender, result) = mpsc::channel();
        let active = Arc::new(());
        let weak = Arc::downgrade(&active);
        let ctx = ctx.clone();
        let spawn = std::thread::Builder::new().name("shelf-smart".into()).spawn(move || {
            // 取消后网络请求可能仍在等响应，不能阻塞本机识别。
            static LOCAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
            static API: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let busy = if action.is_some() { &API } else { &LOCAL };
            let output = if let Ok(_guard) = busy.try_lock() {
                job(&weak)
            } else {
                Self::Error(tab, tr!("上一项正在收尾，请稍后再试", "Another item is finishing. Try again shortly."))
            };
            if sender.send(output).is_ok() {
                ctx.request_repaint();
            }
        });
        if spawn.is_err() {
            return Self::Error(tab, tr!("无法启动处理，请稍后重试", "Could not start. Try again later."));
        }
        Self::Working { result, _active: active, start: Instant::now(), tab, action }
    }
}

impl App {
    pub(crate) fn smart_shelf_file(&mut self, path: PathBuf, ctx: &eframe::egui::Context) {
        self.smart_shelf = SmartShelf::start(ctx, 0, None, move |active| recognize(&path, active));
    }
    pub(crate) fn smart_shelf_text(&mut self, text: String, ctx: &eframe::egui::Context) {
        self.smart_shelf = SmartShelf::start(ctx, 1, None, move |_| {
            let (title, due) = appointment(&text, Local::now().naive_local());
            SmartShelf::Review { text, title, due, path: None }
        });
    }

    pub(crate) fn smart_shelf_page(&mut self, c: &Card, cmds: &mut Vec<Cmd>) -> bool {
        use SmartShelf::*;
        let tab = match &self.smart_shelf {
            Idle => return false,
            Working { tab, .. } | Error(tab, _) => *tab,
            Review { path: None, .. } | Confirm { .. } | Output { .. } => 1,
            _ => 0,
        };
        if tab != self.shelf_tab || tab == 1 && !self.clipboard_active() {
            self.smart_shelf = Idle;
            return false;
        }
        if let Working { result, start, action, .. } = &self.smart_shelf {
            match result.try_recv() {
                Ok(output) => self.smart_shelf = output,
                Err(mpsc::TryRecvError::Empty) if start.elapsed() < Duration::from_secs(30) => {
                    c.ui.ctx().request_repaint_after(Duration::from_secs(30).saturating_sub(start.elapsed()));
                }
                Err(_) if action.is_some() => {
                    self.smart_shelf =
                        Error(tab, tr!("API 请求超时或中断，请稍后重试", "API request timed out or stopped."))
                }
                Err(_) => {
                    self.smart_shelf = Error(tab, tr!(
                        "识别超时或中断，请缩小文件后重试",
                        "Recognition stopped. Try a smaller file."
                    ))
                }
            }
        }
        c.fill(42.0, 31.0, 335.0, 93.0, 12.0, theme::CARD);
        let line = |y: f32, s: &str, accent: bool| {
            let (ink, weight) = if accent { (theme::CYAN, W::Semibold) } else { (theme::WHITE, W::Regular) };
            let value = c.fit(s, 11.0, weight, 311.0);
            c.text(54.0, y, &value, 11.0, weight, ink, H::Left);
            if value != s {
                c.hit(54.0, y - 11.0, 311.0, 14.0, ("smart-detail", y as i32)).on_hover_text(s);
            }
        };
        let button = |x: f32, w: f32, label: &str, primary: bool| {
            let (r, b) = capsule(
                c,
                x,
                99.0,
                w,
                20.0,
                label,
                if primary { theme::BLUE_DEEP } else { theme::BTN },
                if primary { theme::LINK } else { theme::BTN_HOVER },
            );
            b.centered_text(x + w * 0.5, 109.0, label, 10.5, W::Semibold, theme::WHITE, H::Center);
            r.clicked()
        };
        let close = if matches!(self.smart_shelf, Working { .. }) {
            tr!("取消", "Cancel")
        } else {
            tr!("返回", "Back")
        };
        if button(53.0, 53.0, close, false) {
            if let Confirm { text, .. } = std::mem::take(&mut self.smart_shelf) {
                self.smart_shelf_text(text, c.ui.ctx());
            }
            return true;
        }
        let drag_text = |label: &str| {
            let r = c
                .hit_drag(113., 99., 71., 20., "smart-drag")
                .on_hover_cursor(eframe::egui::CursorIcon::Grab)
                .on_hover_text(tr!("拖到接受文字的应用", "Drag into a text field"));
            c.centered_text(148.5, 109., label, 10.5, W::Semibold, theme::CYAN, H::Center);
            r.drag_started()
        };
        let setup = |app: &mut App| {
            app.shelf_api.scroll = true;
            app.settings_tab = crate::app::PAGE_SETTINGS_TABS[crate::app::SHELF_PAGE];
            app.open_settings();
        };
        let todo_enabled = self.module_on(TODO_PAGE);
        match &mut self.smart_shelf {
            Idle => return false,
            Working { action: Some(action), .. } => {
                line(60.0, action.label(), true);
                line(
                    81.0,
                    tr!("等待 API 返回结果… 取消后停止等待", "Waiting for the API… Cancel to stop waiting."),
                    false,
                );
            }
            Working { .. } => {
                line(60.0, tr!("正在本机识别…", "Reading on this device…"), true);
                line(
                    81.0,
                    tr!(
                        "原件保留在本机，长文档最多抽取 6 页",
                        "Files stay local. Up to 6 PDF pages are sampled."
                    ),
                    false,
                );
            }
            Error(_, msg) => {
                line(71.0, msg, false);
                if self.shelf_tab == 1 && button(262.0, 103.0, tr!("API 设置", "API settings"), true) {
                    setup(self);
                }
            }
            Confirm { action, text } => {
                let label = action.label();
                let n = text.chars().count();
                line(
                    48.0,
                    &tr!("{label} · {n} 字 · 使用你的 API，可能计费", "{label} · {n} chars · Your API may charge";),
                    true,
                );
                if let Some(target) = &self.shelf_api.saved {
                    line(68.0, &tr!("发送至 {}", "Send to {}"; target.endpoint), false);
                    line(87.0, &tr!("模型 · {}", "Model · {}"; target.model), false);
                    if button(279.0, 86.0, tr!("发送", "Send"), true) {
                        let (target, action, text) = (target.clone(), *action, std::mem::take(text));
                        self.smart_shelf = SmartShelf::start(c.ui.ctx(), 1, Some(action), move |active| {
                            api::run(target, action, text, active)
                        });
                        return true;
                    }
                } else {
                    line(
                        68.0,
                        tr!("请先设置服务地址、模型和 API 密钥", "Set up your API endpoint, model and key."),
                        false,
                    );
                    line(87.0, tr!("设置完成后，回到这里确认发送", "Return here to review and send."), false);
                }
                let configured = self.shelf_api.saved.is_some();
                if button(
                    if configured { 175.0 } else { 267.0 },
                    98.0,
                    tr!("API 设置", "API settings"),
                    !configured,
                ) {
                    setup(self);
                }
            }
            Output { action, text, offsets } => {
                // 只排版当前页附近的字，翻页按 UTF-8 字节偏移定位。
                let pos = *offsets.last().unwrap();
                let snippet = text[pos..].chars().take(512).collect();
                let galley = c.painter.layout(snippet, c.font(11.0, W::Regular), theme::WHITE, 311.0 * c.s);
                let mut count = 0;
                for (i, row) in galley.rows.iter().take(3).enumerate() {
                    line(62.0 + i as f32 * 15.0, &row.text(), false);
                    count += row.char_count_including_newline();
                }
                let next = text[pos..].char_indices().nth(count).map(|(offset, _)| pos + offset);
                let page = offsets.len();
                line(46.0, &tr!("{} · 第 {page} 页", "{} · Page {page}"; action.label()), true);
                if page > 1 && button(190.0, 35.0, "‹", false) {
                    offsets.pop();
                }
                if let Some(next) = next {
                    if button(230.0, 35.0, "›", false) {
                        offsets.push(next);
                    }
                }
                if drag_text(tr!("拖出全文", "Drag text")) {
                    cmds.push(Cmd::DragText(text.clone()));
                }
                if button(271.0, 94.0, tr!("复制全文", "Copy text"), true) {
                    cmds.push(Cmd::Copy(text.clone()));
                }
            }
            Summary { lines, pages } => {
                let label = if *pages > PDF_SAMPLE {
                    tr!("本机摘句 · 从 {pages} 页中抽取 6 页","Local summary · 6 of {pages} pages";)
                } else {
                    tr!("本机摘句 · 共 {pages} 页","Local summary · {pages} pages";)
                };
                line(46.0, &label, true);
                for (i, s) in lines.iter().enumerate() {
                    line(62.0 + i as f32 * 15.0, &format!("{}   {s}", i + 1), false);
                }
                if drag_text(tr!("拖出摘要", "Drag text")) {
                    cmds.push(Cmd::DragText(lines.join("\n")));
                }
                if button(269.0, 96.0, tr!("复制摘要", "Copy summary"), true) {
                    cmds.push(Cmd::Copy(lines.join("\n")));
                }
            }
            Review { text, title, due, path } => {
                if path.is_some() {
                    line(48.0, tr!("本机识别 · 请核对内容和时间", "Local OCR · Check the text and time"), true);
                    line(68.0, title, false);
                    line(
                        87.0,
                        due.as_deref().unwrap_or(tr!(
                            "未识别到未来时间，可在下一步设置",
                            "Set the time in the next step."
                        )),
                        false,
                    );
                    if button(191.0, 82.0, tr!("复制全文", "Copy text"), false) {
                        cmds.push(Cmd::Copy(text.clone()));
                    }
                    if drag_text(tr!("拖出全文", "Drag text")) {
                        cmds.push(Cmd::DragText(text.clone()));
                    }
                } else {
                    line(48.0, tr!("文字处理", "Text tools"), true);
                    let snippet: String = text.chars().take(140).collect();
                    line(68.0, &crate::clipboard::preview(&snippet), false);
                    line(
                        87.0,
                        tr!(
                            "待办在本机提取，翻译与润色需确认后发送到你的 API",
                            "Tasks stay local. Confirm before sending to your API."
                        ),
                        false,
                    );
                    let translate = button(130.0, 71.0, tr!("译成中文", "Translate"), false);
                    if translate || button(207.0, 66.0, tr!("英文润色", "Polish"), false) {
                        self.shelf_api.load();
                        self.smart_shelf = Confirm {
                            action: if translate { Action::Translate } else { Action::Polish },
                            text: std::mem::take(text),
                        };
                        return true;
                    }
                }
                if button(279.0, 86.0, tr!("核对待办", "Review task"), true) {
                    if todo_enabled {
                        let (title, due, path) = (title.clone(), due.clone(), path.clone());
                        self.review_shelf_task(title, due, path);
                        self.smart_shelf = Idle;
                    } else {
                        self.say(tr!("请先在页面管理开启待办", "Enable Tasks in Pages first."));
                    }
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn smart_shelf_time_ranges_do_not_turn_into_dates() {
        let now = NaiveDate::from_ymd_opt(2026, 12, 12).unwrap().and_hms_opt(10, 0, 0).unwrap();
        let due = |s| appointment(s, now).1;
        assert_eq!(due("明天 14:05-15:00 开会").as_deref(), Some("2026-12-13 14:05"));
        assert_eq!(due("明天 14：00 - 15：00 集合").as_deref(), Some("2026-12-13 14:00"));
        assert_eq!(due("明天14点05-15点00开会").as_deref(), Some("2026-12-13 14:05"));
        assert_eq!(due("后天14时05-15时00开会").as_deref(), Some("2026-12-14 14:05"));
        assert_eq!(due("日期：12-20 时间 14点05-15点00").as_deref(), Some("2026-12-20 14:05"));
        assert_eq!(due("14:05-15:00 开会\n2027-01-03").as_deref(), Some("2027-01-03 14:05"));
        assert_eq!(due("12-20 14:05-15:00 开会").as_deref(), Some("2026-12-20 14:05"));
        assert_eq!(due("日期：12-20 14:00").as_deref(), Some("2026-12-20 14:00"));
        assert_eq!(due("日期：2027-01-03 14:00").as_deref(), Some("2027-01-03 14:00"));
        assert_eq!(due("日期:2028-01-03 14:00").as_deref(), Some("2028-01-03 14:00"));
    }

    #[test]
    fn smart_shelf_appointment_requires_valid_time() {
        let now = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap().and_hms_opt(10, 0, 0).unwrap();
        let due = |s| appointment(s, now).1;
        assert_eq!(due("明天下午3点半到西门集合").as_deref(), Some("2027-01-01 15:30"));
        assert_eq!(due("电 影 票\n2027 年 01 月 03 日 19 ： 20 开场").as_deref(), Some("2027-01-03 19:20"));
        assert_eq!(due("1月2日 19:00 聚餐").as_deref(), Some("2027-01-02 19:00"));
        assert!(due("今天09:05开会").is_none());
        assert_eq!(due("08:00\n电影票\n2029-01-25    19:30   开场").as_deref(), Some("2029-01-25 19:30"));
        let sample = appointment("电 影 票 海 边 的 灯 塔\n星 海 影 城\n2029 一 01 一 25 1 9 ： 30 开 场", now);
        assert_eq!(sample.1.as_deref(), Some("2029-01-25 19:30"));
        assert_eq!(sample.0, "电影票海边的灯塔 · 星海影城");
        assert!(due("2027-02-29 14:30").is_none());
        assert!(due("25:00 越界").is_none());
        assert!(due("稍后见").is_none());
    }
    #[test]
    fn smart_shelf_abstract_is_bounded_and_deduplicated() {
        let input =
            "报告\n本周出货量持续增长。二季度收入较去年增长。二季度收入较去年增长。\n预计三季度将继续增长。";
        assert_eq!(
            abstract_lines(input),
            ["本周出货量持续增长。", "二季度收入较去年增长。", "预计三季度将继续增长。"]
        );
        assert!(abstract_lines("").is_empty());
        assert_eq!(abstract_lines("预 计 成 本 将 下 降 12.8%。"), ["预计成本将下降12.8%。"]);
    }

    #[test]
    #[ignore = "由隔离识别测试启动"]
    fn reader_child() {
        if let Some(path) = std::env::var_os("DAOZAI_READER_TEST_FILE") {
            run_shelf_reader(Path::new(&path));
        }
    }

    #[test]
    fn smart_shelf_offline_ocr_fixtures() {
        let Some(dir) = std::env::var_os("DAOZAI_SMART_FIXTURES").map(PathBuf::from) else { return };
        let active = Arc::new(());
        let read = |file: &str| recognize(&dir.join(file), &Arc::downgrade(&active));
        match read("movie.png") {
            SmartShelf::Review { text, due, .. } => {
                assert_eq!(due.as_deref(), Some("2029-01-25 19:30"), "{text}")
            }
            SmartShelf::Error(_, msg) => panic!("{msg}"),
            _ => panic!("缺少待办预览"),
        }
        match read("report.pdf") {
            SmartShelf::Summary { lines, pages } => {
                assert_eq!(pages, 1);
                assert_eq!(lines.len(), 3, "{lines:?}");
            }
            SmartShelf::Error(_, msg) => panic!("{msg}"),
            _ => panic!("缺少本机摘句"),
        }
    }
}
