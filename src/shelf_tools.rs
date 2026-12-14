//! 置物架批处理。每次只启动一个后台任务，完成时唤醒界面。
use crate::app::App;
use crate::paint::{capsule, Card, H};
use crate::theme::{self, size, W};
use eframe::egui::{Color32, Context};
use image::{DynamicImage, ImageDecoder, ImageFormat, RgbaImage};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

#[derive(Default)]
pub(crate) struct Tools {
    pub(crate) selection: Option<HashSet<PathBuf>>,
    pending: Option<Receiver<io::Result<Vec<PathBuf>>>>,
}

#[derive(Clone, Copy)]
enum Operation {
    Zip,
    Compress,
    Half,
    Join,
}

fn output_dir() -> io::Result<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    if std::env::var_os("DAOZAI_DATA_DIR").is_some() {
        return Ok(crate::model::config_dir().join("岛仔导出"));
    }
    unsafe {
        let wide =
            SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).map_err(io::Error::other)?;
        let path = wide.to_string();
        CoTaskMemFree(Some(wide.0.cast()));
        Ok(PathBuf::from(path.map_err(io::Error::other)?).join("岛仔导出"))
    }
}

fn numbered(name: &str, n: usize) -> String {
    if n == 1 {
        return name.to_owned();
    }
    let path = Path::new(name);
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let suffix = &name[stem.len()..];
    format!("{stem} ({n}){suffix}")
}

fn archive(files: &[PathBuf], out: &mut BufWriter<File>) -> io::Result<()> {
    use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};
    let mut zip = ZipWriter::new(out);
    let mut names = HashSet::new();
    for path in files {
        let mut source = File::open(path)?;
        let size = source.metadata()?.len();
        let base = path.file_name().unwrap_or_default().to_string_lossy();
        let name = (1..).map(|i| numbered(&base, i)).find(|s| names.insert(s.to_lowercase())).unwrap();
        // 成片等大文件直接流式存储，不再整段压缩。
        let method =
            if size > 8 * 1024 * 1024 { CompressionMethod::Stored } else { CompressionMethod::Deflated };
        zip.start_file(
            name,
            SimpleFileOptions::default().compression_method(method).large_file(size >= u32::MAX as u64),
        )?;
        io::copy(&mut source, &mut zip)?;
    }
    zip.finish()?;
    Ok(())
}

const MAX_PIXELS: u64 = 24_000_000;
fn oversized() -> io::Error {
    io::Error::other("图片过大，请缩小后再试")
}

fn read_image(path: &Path) -> io::Result<DynamicImage> {
    if fs::metadata(path)?.len() > 64 * 1024 * 1024 {
        return Err(oversized());
    }
    let mut reader = image::ImageReader::open(path)?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(32768);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(io::Error::other)?;
    let (width, height) = decoder.dimensions();
    if width == 0
        || height == 0
        || u64::from(width) * u64::from(height) > MAX_PIXELS
        || decoder.total_bytes() > 128 * 1024 * 1024
    {
        return Err(oversized());
    }
    let orientation = decoder.orientation().map_err(io::Error::other)?;
    let mut picture = DynamicImage::from_decoder(decoder).map_err(io::Error::other)?;
    picture.apply_orientation(orientation);
    Ok(picture)
}

fn write_image(op: Operation, files: &[PathBuf], out: &mut BufWriter<File>) -> io::Result<()> {
    let picture = read_image(&files[0])?;
    match op {
        Operation::Compress => {
            // JPEG 没有透明通道，透明区合成白底。
            let rgb = if picture.color().has_alpha() {
                let mut bg = RgbaImage::from_pixel(picture.width(), picture.height(), image::Rgba([255; 4]));
                image::imageops::overlay(&mut bg, &picture, 0, 0);
                drop(picture);
                DynamicImage::ImageRgba8(bg).into_rgb8()
            } else {
                picture.into_rgb8()
            };
            image::codecs::jpeg::JpegEncoder::new_with_quality(out, 78).encode_image(&rgb)
        }
        Operation::Half => {
            let small = picture.thumbnail_exact((picture.width() / 2).max(1), (picture.height() / 2).max(1));
            small.write_to(out, ImageFormat::Png)
        }
        Operation::Join => {
            // 每次仅解码一张，按首图宽度等比例拼接。
            let width = picture.width().min(1440);
            let mut pixels = Vec::new();
            let mut total = 0u32;
            let parts = std::iter::once(Ok(picture)).chain(files[1..].iter().map(|p| read_image(p)));
            for part in parts {
                let image = part?;
                let height = ((image.height() * width + image.width() / 2) / image.width()).max(1);
                if total + height > 32768 || u64::from(width) * u64::from(total + height) > MAX_PIXELS {
                    return Err(oversized());
                }
                let frame = if image.width() == width {
                    image
                } else {
                    image.resize_exact(width, height, image::imageops::FilterType::Triangle)
                };
                pixels.extend(frame.into_rgba8().into_raw());
                total += height;
            }
            DynamicImage::ImageRgba8(RgbaImage::from_raw(width, total, pixels).ok_or_else(oversized)?)
                .write_to(out, ImageFormat::Png)
        }
        Operation::Zip => unreachable!(),
    }
    .map_err(io::Error::other)
}

struct PendingExport {
    tmp: Option<PathBuf>,
    name: String,
}

impl Drop for PendingExport {
    fn drop(&mut self) {
        if let Some(tmp) = &self.tmp {
            let _ = fs::remove_file(tmp);
        }
    }
}

impl PendingExport {
    // MoveFileW 不替换已有文件，重名时无需重新编码。
    fn publish(mut self) -> io::Result<PathBuf> {
        use windows::core::HSTRING;
        use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS};
        use windows::Win32::Storage::FileSystem::MoveFileW;

        let tmp = self.tmp.as_ref().unwrap();
        let source = HSTRING::from(tmp.as_os_str());
        let collision = [ERROR_ALREADY_EXISTS.to_hresult(), ERROR_FILE_EXISTS.to_hresult()];
        for n in 1.. {
            let dest = tmp.with_file_name(numbered(&self.name, n));
            match unsafe { MoveFileW(&source, &HSTRING::from(dest.as_os_str())) } {
                Ok(()) => {
                    self.tmp = None;
                    return Ok(dest);
                }
                Err(err) if collision.contains(&err.code()) => continue,
                Err(err) => return Err(io::Error::other(err)),
            }
        }
        unreachable!()
    }
}

fn export(
    dir: &Path,
    name: &str,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> io::Result<PendingExport> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SERIAL: AtomicU64 = AtomicU64::new(0);

    loop {
        let i = SERIAL.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".daozai-{}-{i}.part", std::process::id()));
        let file = match File::create_new(&tmp) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        };
        let pending = PendingExport { tmp: Some(tmp), name: name.to_owned() };
        let mut out = BufWriter::with_capacity(128 * 1024, file);
        write(&mut out)?;
        out.flush()?;
        return Ok(pending);
    }
}

fn process(op: Operation, files: &[PathBuf], dir: &Path) -> io::Result<Vec<PathBuf>> {
    if files.is_empty() || files.iter().any(|p| !p.is_file()) {
        return Err(io::Error::other("请选择可访问的文件，暂不处理文件夹"));
    }
    let suffix = match op {
        Operation::Zip => "打包.zip",
        Operation::Compress => "压缩.jpg",
        Operation::Half => "缩小.png",
        Operation::Join => "长图.png",
    };
    let mut pending = Vec::new();
    fs::create_dir_all(dir)?;
    let per_file = matches!(op, Operation::Compress | Operation::Half);
    for (i, path) in files.iter().enumerate() {
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let name = format!("{}-{suffix}", stem.chars().take(80).collect::<String>());
        pending.push(export(dir, &name, |out| match op {
            Operation::Zip => archive(files, out),
            _ => write_image(op, &files[i..], out),
        })?);
        if !per_file {
            break;
        }
    }
    // 整批编码成功后才发布；后续改名失败也不按正式路径回删，避免误删被替换的文件。
    pending.into_iter().map(PendingExport::publish).collect()
}

pub(crate) fn smart_label(p: &Path) -> Option<&'static str> {
    match p.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "pdf" => Some(crate::tr!("三句摘要", "Summary")),
        "jpg" | "jpeg" | "png" | "webp" | "bmp" | "tif" | "tiff" | "heic" | "gif" => {
            Some(crate::tr!("提取待办", "Tasks"))
        }
        _ => None,
    }
}

impl App {
    pub(crate) fn shelf_tools_bar(&mut self, c: &Card) -> bool {
        if self.shelf_tools.pending.is_some() {
            c.text(
                43.0,
                121.0,
                crate::tr!("处理中…", "Working…"),
                size::SMALL,
                W::Semibold,
                theme::BLUE,
                H::Left,
            );
            return false;
        }
        let mut x = 42.0;
        let mut button = |id: &str, text: &str, hint: &str, accent: bool| {
            let w = c.text_w(text, size::SMALL, W::Semibold) + 14.0;
            let (bg, hover) = if accent {
                (Color32::from_rgb(26, 84, 143), Color32::from_rgb(33, 106, 181))
            } else {
                (theme::BTN, theme::BTN_HOVER)
            };
            let (response, card) = capsule(c, x, 109.0, w, 17.0, id, bg, hover);
            card.centered_text(x + w / 2.0, 117.5, text, size::SMALL, W::Semibold, theme::WHITE, H::Center);
            x += w + 4.0;
            response.on_hover_text(hint).clicked()
        };
        let Some(selection) = &mut self.shelf_tools.selection else {
            if button(
                "shelf-tools",
                crate::tr!("文件处理", "Tools"),
                crate::tr!(
                    "选择文件打包、压缩图片、缩小或拼长图",
                    "Select files to zip, compress, resize or stitch"
                ),
                true,
            ) {
                let selected = self.shelf.items.iter().skip(self.shelf_first).take(5).cloned().collect();
                self.shelf_tools.selection = Some(selected);
                self.confirm_clear = None;
            }
            if self.shelf.items.len() == 1 {
                if let Some(label) = smart_label(&self.shelf.items[0]) {
                    if button(
                        "shelf-smart",
                        label,
                        crate::tr!("在本机识别文件内容", "Read this file locally"),
                        false,
                    ) {
                        self.smart_shelf_file(self.shelf.items[0].clone(), c.ui.ctx());
                    }
                }
            }
            return false;
        };
        if button("shelf-back", crate::tr!("返回", "Back"), crate::tr!("退出文件处理", "Exit selection"), false)
        {
            self.shelf_tools.selection = None;
            return true;
        }
        let all = selection.len() == self.shelf.items.len();
        if button(
            "shelf-all",
            if all { crate::tr!("全不选", "None") } else { crate::tr!("全选", "All") },
            crate::tr!("点击文件可单独勾选", "Click files to select individually"),
            false,
        ) {
            if all {
                selection.clear()
            } else {
                selection.extend(self.shelf.items.iter().cloned());
            }
        }
        if selection.is_empty() {
            c.text(
                173.0,
                121.0,
                crate::tr!("点选要处理的文件", "Choose files"),
                size::SMALL,
                W::Regular,
                theme::GRAY,
                H::Left,
            );
            return true;
        }
        let count = selection.len();
        let images = selection.iter().all(|p| {
            p.extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| ["jpg", "jpeg", "png", "webp"].iter().any(|ext| s.eq_ignore_ascii_case(ext)))
        });
        let smart = if count == 1 {
            selection.iter().next().and_then(|p| smart_label(p).map(|label| (p, label)))
        } else {
            None
        };
        let op = if button(
            "shelf-zip",
            &crate::tr!("打包 {count}","ZIP {count}";),
            crate::tr!("打包所选文件为 ZIP，原件保留", "Save selected files to a new ZIP"),
            true,
        ) {
            Some(Operation::Zip)
        } else if images
            && button(
                "shelf-jpeg",
                crate::tr!("压缩", "JPEG"),
                crate::tr!("导出 JPEG，质量 78%，透明处填白", "Export JPEG at 78% quality on white"),
                false,
            )
        {
            Some(Operation::Compress)
        } else if images
            && button(
                "shelf-half",
                crate::tr!("缩小 50%", "50%"),
                crate::tr!("宽高减半，另存为 PNG", "Save PNG at half dimensions"),
                false,
            )
        {
            Some(Operation::Half)
        } else if images
            && count > 1
            && button(
                "shelf-join",
                crate::tr!("拼长图", "Join"),
                crate::tr!(
                    "按架上顺序从上往下拼接，宽度跟随首图，最高 1440 像素",
                    "Join vertically in shelf order, up to 1440 px wide"
                ),
                false,
            )
        {
            Some(Operation::Join)
        } else {
            None
        };
        if let Some((path, label)) = smart {
            if button("shelf-smart", label, crate::tr!("在本机识别文件内容", "Read this file locally"), false)
            {
                let file = path.clone();
                self.shelf_tools.selection = None;
                self.smart_shelf_file(file, c.ui.ctx());
            }
        }
        if let Some(op) = op {
            self.start_shelf_tools(c.ui.ctx(), op);
        }
        true
    }

    pub(crate) fn poll_shelf_tools(&mut self) {
        let Some(rx) = &self.shelf_tools.pending else { return };
        let result = match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(io::Error::other("处理任务已停止")),
            Ok(output) => output,
        };
        self.shelf_tools.pending = None;
        match result {
            Ok(paths)=>{
                let count=paths.len();
                let outputs: HashSet<_> = paths.iter().collect();
                self.shelf.items.retain(|p|!outputs.contains(p));
                for p in paths {
                    self.shelf_born.insert(p.clone(),self.t);
                    self.shelf.items.push(p);
                }
                self.shelf.save();
                self.shelf_first=self.shelf.items.len().saturating_sub(5);
                self.pet.react(crate::extras::PetState::Happy);
                self.say(crate::tr!("已生成 {count} 个文件，可直接拖出","Created {count} files. Drag to use." ;));
            }
            Err(err)=>self.say(crate::tr!("处理失败 · {reason}","Failed · {reason}";reason=err.to_string().chars().take(24).collect::<String>())),
        }
    }

    fn start_shelf_tools(&mut self, ctx: &Context, op: Operation) {
        if self.shelf_tools.pending.is_some() {
            return;
        }
        let Some(selected) = self.shelf_tools.selection.take() else {
            return;
        };
        let paths: Vec<_> = self.shelf.items.iter().filter(|p| selected.contains(*p)).cloned().collect();
        let (tx, rx) = mpsc::channel();
        let wake = ctx.clone();
        if std::thread::Builder::new()
            .name("daozai-shelf".into())
            .spawn(move || {
                let result = output_dir().and_then(|dir| process(op, &paths, &dir));
                let _ = tx.send(result);
                wake.request_repaint();
            })
            .is_ok()
        {
            self.shelf_tools.pending = Some(rx);
        } else {
            self.say(crate::tr!("无法启动文件处理", "Could not start file processing"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shelf_tools_failed_batch_keeps_other_files_at_the_final_path() {
        let dir = std::env::temp_dir().join(format!(
            "daozai-batch-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir(&dir).unwrap();
        let dest = dir.join("甲.png");
        let first = export(&dir, "甲.png", |out| out.write_all(b"first")).unwrap();
        let second = export(&dir, "乙.png", |_| {
            assert!(!dest.exists(), "整批编码结束前不应出现正式文件");
            fs::write(&dest, b"other")?;
            Err(io::Error::other("后续图片编码失败"))
        });
        assert!(second.is_err());
        drop(first);
        assert_eq!(fs::read(&dest).unwrap(), b"other");
        let ready = export(&dir, "甲.png", |out| out.write_all(b"ready")).unwrap();
        let missing = export(&dir, "乙.png", |out| out.write_all(b"missing")).unwrap();
        let published = ready.publish().unwrap();
        fs::write(&published, b"replacement").unwrap();
        fs::remove_file(missing.tmp.as_ref().unwrap()).unwrap();
        assert!(missing.publish().is_err());
        assert_eq!(fs::read(&published).unwrap(), b"replacement");
        assert_eq!(fs::read(&dest).unwrap(), b"other");
        fs::remove_file(published).unwrap();
        fs::remove_file(dest).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn shelf_tools_publish_only_finished_files_and_keep_concurrent_names() {
        let dir = std::env::temp_dir().join(format!(
            "daozai-export-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir(&dir).unwrap();
        let name = "素材-打包.zip";
        let dest = dir.join(name);
        let failed = export(&dir, name, |out| {
            out.write_all(b"partial")?;
            out.flush()?;
            assert!(!dest.exists());
            Err(io::Error::other("写入中断"))
        });
        assert!(failed.is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let saved = export(&dir, name, |out| {
            out.write_all(b"complete")?;
            fs::write(&dest, b"other")
        })
        .unwrap()
        .publish()
        .unwrap();
        assert_eq!(saved, dir.join("素材-打包 (2).zip"));
        assert_eq!(fs::read(&dest).unwrap(), b"other");
        assert_eq!(fs::read(&saved).unwrap(), b"complete");
        fs::remove_file(dest).unwrap();
        fs::remove_file(saved).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn shelf_tools_images_preserve_sources_and_rollback_bad_batch() {
        let dir = std::env::temp_dir().join(format!(
            "daozai-tools-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir(&dir).unwrap();
        let paths = [dir.join("甲.png"), dir.join("乙.png")];
        for (path, w, h, color) in [(&paths[0], 8, 4, [255, 0, 0, 255]), (&paths[1], 4, 6, [0, 0, 255, 255])] {
            RgbaImage::from_pixel(w, h, image::Rgba(color)).save(path).unwrap();
        }
        let output = dir.join("out");
        let originals = paths.each_ref().map(|p| fs::read(p).unwrap());
        let mut files = process(Operation::Half, &paths, &output).unwrap();
        assert_eq!(image::image_dimensions(&files[0]).unwrap(), (4, 2));
        assert_eq!(image::image_dimensions(&files[1]).unwrap(), (2, 3));
        files.extend(process(Operation::Compress, &paths, &output).unwrap());
        assert_eq!(image::image_dimensions(&files[2]).unwrap(), (8, 4));
        files.extend(process(Operation::Join, &paths, &output).unwrap());
        let joined = image::open(&files[4]).unwrap().into_rgba8();
        assert_eq!(joined.dimensions(), (8, 16));
        assert_eq!(joined.get_pixel(3, 3).0, [255, 0, 0, 255]);
        assert_eq!(joined.get_pixel(3, 4).0, [0, 0, 255, 255]);
        assert_eq!(paths.each_ref().map(|p| fs::read(p).unwrap()), originals);

        let bad = dir.join("坏图.png");
        fs::write(&bad, b"not a png").unwrap();
        assert!(process(Operation::Half, &[paths[0].clone(), bad.clone()], &output).is_err());
        assert_eq!(fs::read_dir(&output).unwrap().count(), files.len());
        assert!(process(Operation::Zip, std::slice::from_ref(&dir), &output).is_err());
        for p in files.into_iter().chain(paths).chain([bad]) {
            fs::remove_file(p).unwrap();
        }
        fs::remove_dir(output).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
