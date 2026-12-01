use crate::capture::Crop;
use base64::{engine::general_purpose::STANDARD, write::EncoderWriter};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, BufWriter, Write},
    mem::{size_of, zeroed},
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    ptr::null,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        Threading::CREATE_NO_WINDOW,
    },
};

mod warm;

const TIMEOUT: Duration = Duration::from_secs(60);
const NO_TEXT: &str = "选区里没有识别到文字。请尝试只框选需要的段落。";
const TIMEOUT_MESSAGE: &str = "OCR 超时，已结束本次识别。请缩小选区后重试。";
const DETECTOR_SIDE: usize = 2048;
const INSTALLER_URL: &str =
    "https://github.com/huanghu996/SnipText/releases/latest/download/SnipText-Setup-x64.exe";

pub fn recognize(crop: &Crop, lang: &str) -> Result<String, String> {
    let directory = crate::ocr_health::engine(None)?;
    match run_engine(&directory, crop, lang, TIMEOUT, true) {
        Ok(text) => Ok(text),
        Err(Failure::Input(error)) => Err(input_message(error)),
        Err(Failure::Component(error)) => {
            crate::ocr_health::log(&error);
            let repaired = crate::ocr_health::engine(Some(&directory))?;
            match run_engine(&repaired, crop, lang, TIMEOUT, true) {
                Ok(text) => Ok(text),
                Err(Failure::Input(error)) => Err(input_message(error)),
                Err(Failure::Component(error)) => {
                    crate::ocr_health::mark_failed(&repaired, &error);
                    Err(crate::ocr_health::UNAVAILABLE.into())
                }
            }
        }
    }
}

/// Keeps an OCR engine with the models for `language` loaded in the
/// background, or stops it when `None`.
pub fn prewarm(language: Option<&str>) {
    warm::configure(language);
}

pub fn prepare(manual: bool, report: &mut dyn FnMut(&str)) -> Result<(), String> {
    crate::ocr_health::engine_with_report(None, manual, report).map(|_| ())
}

fn input_message(error: String) -> String {
    if error == NO_TEXT || error == TIMEOUT_MESSAGE {
        return error;
    }
    crate::ocr_health::log(&error);
    "未能识别这张截图。请重新框选文字后再试。".into()
}

#[derive(Debug)]
enum Failure {
    Component(String),
    Input(String),
}

impl From<String> for Failure {
    fn from(value: String) -> Self {
        Self::Input(value)
    }
}

impl From<Failure> for String {
    fn from(value: Failure) -> Self {
        match value {
            Failure::Component(e) | Failure::Input(e) => e,
        }
    }
}

impl From<&str> for Failure {
    fn from(value: &str) -> Self {
        Self::Input(value.into())
    }
}

pub(crate) fn recognize_in(
    directory: &Path,
    crop: &Crop,
    lang: &str,
    timeout: Duration,
) -> Result<String, String> {
    run_engine(directory, crop, lang, timeout, false).map_err(String::from)
}

pub(crate) fn probe(directory: &Path) -> Result<(), String> {
    let mut image = png::Decoder::new(&include_bytes!("../tests/ocr_sample.png")[..])
        .read_info()
        .map_err(|e| e.to_string())?;
    let mut rgba = vec![0; image.output_buffer_size()];
    let frame = image.next_frame(&mut rgba).map_err(|e| e.to_string())?;
    let crop = Crop {
        width: frame.width,
        height: frame.height,
        rgba,
    };
    let recognized = recognize_in(directory, &crop, "en", Duration::from_secs(15))?;
    if recognized == "Screen capture\nPortable text" {
        Ok(())
    } else {
        Err("OCR built-in sample mismatch".into())
    }
}

fn run_engine(
    directory: &Path,
    crop: &Crop,
    lang: &str,
    timeout: Duration,
    reuse: bool,
) -> Result<String, Failure> {
    let expected = (crop.width as usize)
        .checked_mul(crop.height as usize)
        .and_then(|n| n.checked_mul(4));
    if crop.width == 0 || crop.height == 0 || expected != Some(crop.rgba.len()) {
        return Err("截图像素数据无效。".into());
    }
    let deadline = Instant::now() + timeout;
    if let Some(mut worker) = reuse.then(|| warm::take(directory, lang, deadline)).flatten() {
        match worker.read(crop, deadline) {
            // An idle engine can exit on its own. Don't count that against the
            // installed components: start a fresh engine below instead.
            Err(Failure::Component(error)) => {
                log(&format!("prewarmed OCR engine: {error}"));
                drop(worker);
            }
            result => {
                warm::finish(worker, reusable(&result));
                return result;
            }
        }
    }
    let mut worker = Worker::spawn(directory, lang)?;
    worker.wait_ready(deadline)?;
    let result = worker.read(crop, deadline);
    if reuse {
        warm::finish(worker, reusable(&result));
    }
    result
}

fn log(detail: &str) {
    crate::ocr_health::log(detail);
}

// Only a complete exchange leaves the line protocol in a known state.
fn reusable(result: &Result<String, Failure>) -> bool {
    match result {
        Ok(_) => true,
        Err(Failure::Input(error)) => error == NO_TEXT,
        Err(Failure::Component(_)) => false,
    }
}

type Input = BufWriter<ChildStdin>;
type Output = BufReader<ChildStdout>;

// One RapidOCR-json process with its models loaded. It answers one JSON line
// for each image line, so a finished worker can serve the next capture.
struct Worker {
    child: Child,
    input: Input,
    output: Output,
    directory: PathBuf,
    lang: String,
    // Dropped after `Drop::drop` has stopped the process.
    _job: Job,
}

impl Worker {
    fn spawn(directory: &Path, lang: &str) -> Result<Self, Failure> {
        let profile = model_profile(lang)?;
        let engine = check_package(directory, &profile).map_err(Failure::Component)?;
        let job = Job::new()?;
        let mut child = Command::new(&engine)
            .current_dir(directory)
            .args([
                "--ensureAscii=1",
                "--numThread=2",
                "--doAngle=0",
                "--mostAngle=0",
                "--maxSideLen=2048",
                "--ensureLogger=0",
            ])
            .args(profile.iter().map(|&(key, file)| format!("--{key}={file}")))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| {
                Failure::Component(format!(
                    "无法启动离线 OCR 引擎 {}。系统错误：{e}",
                    engine.display()
                ))
            })?;
        if let Err(e) = job.assign(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Failure::Input(e));
        }
        let input = BufWriter::new(child.stdin.take().expect("piped stdin"));
        let output = BufReader::new(child.stdout.take().expect("piped stdout"));
        Ok(Self {
            child,
            input,
            output,
            directory: directory.into(),
            lang: lang.into(),
            _job: job,
        })
    }

    fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn wait_ready(&mut self, deadline: Instant) -> Result<(), Failure> {
        self.guarded(deadline, |_, output| {
            let mut line = String::new();
            loop {
                read_worker_line(output, &mut line).map_err(Failure::Component)?;
                if line.trim_end() == "OCR init completed." {
                    return Ok(());
                }
            }
        })
    }

    fn read(&mut self, crop: &Crop, deadline: Instant) -> Result<String, Failure> {
        self.guarded(deadline, |input, output| {
            exchange(input, output, crop, deadline)
        })
    }

    // The engine blocks on pipes, so the exchange runs on its own thread and a
    // timeout ends the process, which also releases that thread.
    fn guarded<T: Send>(
        &mut self,
        deadline: Instant,
        task: impl FnOnce(&mut Input, &mut Output) -> Result<T, Failure> + Send,
    ) -> Result<T, Failure> {
        let Self {
            child,
            input,
            output,
            ..
        } = self;
        let timeout = deadline.saturating_duration_since(Instant::now());
        thread::scope(|scope| {
            let (tx, rx) = mpsc::channel();
            scope.spawn(move || {
                let _ = tx.send(task(input, output));
            });
            let result = rx.recv_timeout(timeout);
            if result.is_err() {
                let _ = child.kill();
            }
            match result {
                Ok(result) => result,
                Err(mpsc::RecvTimeoutError::Timeout) => Err(TIMEOUT_MESSAGE.into()),
                Err(mpsc::RecvTimeoutError::Disconnected) => Err("OCR 工作线程意外退出。".into()),
            }
        })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // v0.2.0 keeps reading and writing errors on stdin EOF. Always terminate it.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn exchange(
    input: &mut Input,
    output: &mut Output,
    crop: &Crop,
    deadline: Instant,
) -> Result<String, Failure> {
    let mut line = String::new();
    let mut regions = Vec::new();
    let full = Region {
        left: 0,
        top: 0,
        width: crop.width as usize,
        height: crop.height as usize,
    };
    if full.width.max(full.height) > DETECTOR_SIDE {
        group_large_image(crop, full, 0, deadline, &mut regions)?;
    } else {
        regions.push(full);
    }
    let mut blocks = Vec::new();
    for region in regions {
        if Instant::now() >= deadline {
            return Err(TIMEOUT_MESSAGE.into());
        }
        send_region(input, crop, region)?;
        read_worker_line(output, &mut line).map_err(Failure::Component)?;
        append_blocks(&line, region.left, region.top, &mut blocks)?;
    }
    Ok(join_blocks(blocks)?)
}

fn send_region(
    input: &mut Input,
    crop: &Crop,
    region: Region,
) -> Result<(), String> {
    let io_error = |e| format!("无法发送截图给 OCR：{e}");
    input.write_all(br#"{"image_base64":""#).map_err(io_error)?;
    {
        let mut base64 = EncoderWriter::new(&mut *input, &STANDARD);
        {
            let mut png = png::Encoder::new(&mut base64, region.width as u32, region.height as u32);
            png.set_color(png::ColorType::Rgba);
            png.set_depth(png::BitDepth::Eight);
            png.set_compression(png::Compression::Fast);
            let mut writer = png
                .write_header()
                .map_err(|e| format!("无法创建截图 PNG：{e}"))?;
            let mut rows = writer
                .stream_writer_with_size(16 * 1024)
                .map_err(|e| format!("无法编码截图：{e}"))?;
            for y in region.top..region.top + region.height {
                rows.write_all(region.row(crop, y)).map_err(io_error)?;
            }
            rows.finish()
                .map_err(|e| format!("无法完成截图编码：{e}"))?;
            writer
                .finish()
                .map_err(|e| format!("无法完成截图编码：{e}"))?;
        }
        base64.finish().map_err(io_error)?;
    }
    input
        .write_all(b"\"}\n")
        .and_then(|_| input.flush())
        .map_err(io_error)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Region {
    left: usize,
    top: usize,
    width: usize,
    height: usize,
}

impl Region {
    fn row(self, crop: &Crop, y: usize) -> &[u8] {
        let start = (y * crop.width as usize + self.left) * 4;
        &crop.rgba[start..start + self.width * 4]
    }
}

// Keep solid padding around text, and cut exclusively through wide stripes of
// exactly the background color. Complex photographs keep the single-image path.
fn group_large_image(
    crop: &Crop,
    region: Region,
    depth: u8,
    deadline: Instant,
    out: &mut Vec<Region>,
) -> Result<(), String> {
    let background = &crop.rgba[0..4];
    let solid_row = background.repeat(region.width);
    let mut xs = vec![false; region.width];
    let mut ys = vec![false; region.height];
    let mut remaining_columns = xs.len();
    for (dy, occupied_row) in ys.iter_mut().enumerate() {
        if dy % 128 == 0 && Instant::now() >= deadline {
            return Err(TIMEOUT_MESSAGE.into());
        }
        let row = region.row(crop, region.top + dy);
        if row == solid_row {
            continue;
        }
        *occupied_row = true;
        if remaining_columns > 0 {
            for (pixel, occupied_column) in row.chunks_exact(4).zip(&mut xs) {
                if !*occupied_column && pixel != background {
                    *occupied_column = true;
                    remaining_columns -= 1;
                }
            }
        }
    }
    let Some(x) = occupied_span(&xs) else {
        return Ok(());
    };
    let y = occupied_span(&ys).expect("an occupied column implies an occupied row");
    let area = Region {
        left: region.left + x.start,
        top: region.top + y.start,
        width: x.len(),
        height: y.len(),
    };
    if depth < 4 && area.width.max(area.height) > DETECTOR_SIDE {
        let horizontal = whitespace_cut(&ys[y], 48);
        let vertical = whitespace_cut(&xs[x], 96);
        if let Some(split) =
            horizontal.filter(|_| area.height > DETECTOR_SIDE || vertical.is_none())
        {
            group_large_image(
                crop,
                Region {
                    height: split,
                    ..area
                },
                depth + 1,
                deadline,
                out,
            )?;
            group_large_image(
                crop,
                Region {
                    top: area.top + split,
                    height: area.height - split,
                    ..area
                },
                depth + 1,
                deadline,
                out,
            )?;
            return Ok(());
        }
        if let Some(split) = vertical {
            group_large_image(
                crop,
                Region {
                    width: split,
                    ..area
                },
                depth + 1,
                deadline,
                out,
            )?;
            group_large_image(
                crop,
                Region {
                    left: area.left + split,
                    width: area.width - split,
                    ..area
                },
                depth + 1,
                deadline,
                out,
            )?;
            return Ok(());
        }
    }
    out.push(area);
    Ok(())
}

fn occupied_span(ink: &[bool]) -> Option<std::ops::Range<usize>> {
    let first = ink.iter().position(|&present| present)?;
    let last = ink.iter().rposition(|&present| present)?;
    Some(first.saturating_sub(12)..(last + 13).min(ink.len()))
}

fn whitespace_cut(ink: &[bool], minimum: usize) -> Option<usize> {
    let mut start = 0;
    let mut candidates = Vec::new();
    for (index, &occupied) in ink.iter().enumerate() {
        if occupied {
            if start > 0 && index - start >= minimum {
                candidates.push((index + start) / 2);
            }
            start = index + 1;
        }
    }
    candidates
        .into_iter()
        .min_by_key(|at| at.abs_diff(ink.len() / 2))
}

fn read_worker_line(reader: &mut Output, line: &mut String) -> Result<(), String> {
    line.clear();
    if reader
        .read_line(line)
        .map_err(|e| format!("无法读取 OCR 结果：{e}"))?
        == 0
    {
        return Err("OCR 进程提前退出，请确认所选语言的模型和词典完整。".into());
    }
    Ok(())
}

fn check_package(directory: &Path, profile: &[(&str, &str)]) -> Result<PathBuf, String> {
    let engine = directory.join("RapidOCR-json.exe");
    check_resource(&engine, "OCR 引擎")?;
    let models = directory.join("models");
    for &(option, filename) in profile {
        let kind = if option == "keys" {
            "OCR 词典"
        } else {
            "OCR 模型"
        };
        check_resource(&models.join(filename), kind)?;
    }
    Ok(engine)
}

fn check_resource(path: &Path, kind: &str) -> Result<(), String> {
    let kind = crate::i18n::tr(kind);
    let issue = match path.metadata() {
        Ok(metadata) if metadata.is_file() && metadata.len() > 0 => return Ok(()),
        Ok(metadata) if metadata.is_file() => crate::i18n::format("{0}文件为空", &[kind]),
        Ok(_) => crate::i18n::format("缺少 {0}文件", &[kind]),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            crate::i18n::format("缺少 {0}", &[kind])
        }
        Err(err) => crate::i18n::format("无法读取 {0}（系统错误：{1}）", &[kind, &err.to_string()]),
    };
    Err(crate::i18n::format(
        "{0}：{1}\n请下载并运行完整安装包：\n{2}",
        &[&issue, &path.display().to_string(), INSTALLER_URL],
    ))
}

pub(crate) fn model_profile(lang: &str) -> Result<[(&'static str, &'static str); 4], String> {
    let det_v3 = "ch_PP-OCRv3_det_infer.onnx";
    let (det, rec, keys) = match lang {
        "zh-Hans" => (
            "ch_PP-OCRv4_det_infer.onnx",
            "rec_ch_PP-OCRv4_infer.onnx",
            "dict_chinese.txt",
        ),
        "zh-Hant" => (
            det_v3,
            "rec_chinese_cht_PP-OCRv3_infer.onnx",
            "dict_chinese_cht.txt",
        ),
        "en" => (det_v3, "rec_en_PP-OCRv3_infer.onnx", "dict_en.txt"),
        "ja" => (det_v3, "rec_japan_PP-OCRv3_infer.onnx", "dict_japan.txt"),
        "ko" => (det_v3, "rec_korean_PP-OCRv3_infer.onnx", "dict_korean.txt"),
        "ru" => (
            det_v3,
            "rec_cyrillic_PP-OCRv3_infer.onnx",
            "dict_cyrillic.txt",
        ),
        _ => return Err(format!("不支持的 OCR 识别语言：{lang}")),
    };
    // v0.2.0 opens the classification model at startup even when doAngle=0.
    Ok([
        ("det", det),
        ("cls", "ch_ppocr_mobile_v2.0_cls_infer.onnx"),
        ("rec", rec),
        ("keys", keys),
    ])
}

struct TextBlock {
    x: i64,
    y: i64,
    text: String,
}

fn append_blocks(
    line: &str,
    x: usize,
    y: usize,
    result: &mut Vec<TextBlock>,
) -> Result<(), String> {
    let json: Value = serde_json::from_str(line).map_err(|_| "OCR 返回了无法读取的结果。")?;
    match json["code"].as_u64() {
        Some(100) => {
            let blocks = json["data"].as_array().ok_or("OCR 返回了无效的文字块。")?;
            result.extend(blocks.iter().filter_map(|block| {
                let text = block["text"].as_str()?.trim();
                if text.is_empty() {
                    return None;
                }
                let point = &block["box"][0];
                Some(TextBlock {
                    y: y as i64 + point[1].as_i64().unwrap_or(0),
                    x: x as i64 + point[0].as_i64().unwrap_or(0),
                    text: text.into(),
                })
            }));
            Ok(())
        }
        Some(101) => Ok(()),
        Some(code) => Err(format!("离线 OCR 识别失败（错误码 {code}）。")),
        None => Err("OCR 返回了无效的状态码。".into()),
    }
}

fn join_blocks(mut blocks: Vec<TextBlock>) -> Result<String, String> {
    if blocks.is_empty() {
        return Err(NO_TEXT.into());
    }
    blocks.sort_by_key(|block| (block.y, block.x));
    Ok(blocks
        .into_iter()
        .map(|block| block.text)
        .collect::<Vec<_>>()
        .join("\n"))
}

// Terminate local workers even if the tray process is closed during an operation.
pub(crate) struct Job(HANDLE);

impl Job {
    pub(crate) fn new() -> Result<Self, String> {
        unsafe {
            let handle = CreateJobObjectW(null(), null());
            if handle.is_null() {
                return Err(format!(
                    "无法创建本地工作进程作业：{}",
                    std::io::Error::last_os_error()
                ));
            }
            let job = Job(handle);
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                return Err(format!(
                    "无法配置本地工作进程作业：{}",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(job)
        }
    }

    pub(crate) fn assign(&self, child: &Child) -> Result<(), String> {
        if unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle()) } == 0 {
            return Err(format!(
                "无法管理本地工作进程：{}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }
}

// A job handle can be closed from any thread.
unsafe impl Send for Job {}

impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_package_names_each_required_file_without_starting_the_engine() {
        use std::{
            fs, process,
            time::{SystemTime, UNIX_EPOCH},
        };
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("sniptext-ocr-preflight-{}-{nonce}", process::id()));
        fs::create_dir(&dir).unwrap();
        let model_dir = dir.join("models");
        fs::create_dir(&model_dir).unwrap();
        let profile = model_profile("ja").unwrap();
        let engine = dir.join("RapidOCR-json.exe");
        let missing = check_package(&dir, &profile).unwrap_err();
        assert!(
            missing.contains("缺少 OCR 引擎")
                && missing.contains("RapidOCR-json.exe")
                && missing.contains(INSTALLER_URL)
        );
        fs::write(&engine, b"placeholder").unwrap();
        for (option, file) in profile {
            let missing = check_package(&dir, &profile).unwrap_err();
            let description = if option == "keys" {
                "缺少 OCR 词典"
            } else {
                "缺少 OCR 模型"
            };
            assert!(
                missing.contains(description)
                    && missing.contains(file)
                    && missing.contains(INSTALLER_URL)
            );
            fs::write(model_dir.join(file), b"placeholder").unwrap();
        }
        assert_eq!(check_package(&dir, &profile).unwrap(), engine);
        let english = check_package(&dir, &model_profile("en").unwrap()).unwrap_err();
        assert!(english.contains("rec_en_PP-OCRv3_infer.onnx"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn continuous_content_wider_than_detector_is_not_cut() {
        let width = 2500;
        let mut crop = Crop {
            width,
            height: 80,
            rgba: vec![255; width as usize * 80 * 4],
        };
        // A continuous rule spans the full image. Trimming the vertical padding is safe.
        let start = 32 * width as usize * 4;
        crop.rgba[start..start + width as usize * 4].fill(0);
        let mut out = Vec::new();
        let full = Region {
            left: 0,
            top: 0,
            width: width as usize,
            height: 80,
        };
        group_large_image(&crop, full, 0, Instant::now() + TIMEOUT, &mut out).unwrap();
        assert_eq!(
            out,
            [Region {
                left: 0,
                top: 20,
                width: width as usize,
                height: 25
            }]
        );
    }

    #[test]
    fn result_retains_reading_order_and_reports_empty_input() {
        let response = r#"{"code":100,"data":[{"text":"second","box":[[12,72]]},{"text":"first","box":[[14,10]]}]}"#;
        let mut blocks = Vec::new();
        append_blocks(response, 0, 0, &mut blocks).unwrap();
        append_blocks(r#"{"code":101}"#, 0, 0, &mut blocks).unwrap();
        assert_eq!(join_blocks(blocks).unwrap(), "first\nsecond");
        assert_eq!(join_blocks(Vec::new()).unwrap_err(), NO_TEXT);
        assert!(append_blocks("garbled", 0, 0, &mut Vec::new()).is_err());
        assert!(model_profile("unknown").is_err());
    }

    fn load_png(bytes: &[u8]) -> Crop {
        let mut reader = png::Decoder::new(bytes).read_info().unwrap();
        let mut rgba = vec![0; reader.output_buffer_size()];
        let frame = reader.next_frame(&mut rgba).unwrap();
        assert_eq!(frame.color_type, png::ColorType::Rgba);
        Crop {
            width: frame.width,
            height: frame.height,
            rgba,
        }
    }

    fn character_edits(expected: &str, actual: &str) -> usize {
        let actual: Vec<char> = actual.chars().collect();
        let mut previous: Vec<usize> = (0..=actual.len()).collect();
        for (i, a) in expected.chars().enumerate() {
            let mut current = vec![i + 1];
            for (j, b) in actual.iter().enumerate() {
                let replace = previous[j] + usize::from(a != *b);
                current.push(replace.min(previous[j + 1] + 1).min(current[j] + 1));
            }
            previous = current;
        }
        previous[actual.len()]
    }

    #[test]
    #[ignore = "Requires the published engine in dist/ocr; run scripts/prepare-ocr.ps1 first"]
    fn bilingual_model_reads_mixed_english_and_chinese_screenshots() {
        let cases: [(&str, &[u8], &str, usize, usize); 3] = [
            (
                "mixed",
                include_bytes!("../tests/ocr_bilingual_mixed.png"),
                "项目名称 SnipText 版本 0.1.3\nStatus: Ready，中文识别已开启\n翻译 API 返回 200 OK\n按 Ctrl+C 复制 OCR 结果",
                11, 0,
            ),
            (
                "English",
                include_bytes!("../tests/ocr_bilingual_english.png"),
                "Screen capture and translation\nCopy the selected text with Ctrl+C\nVersion 2.4.1 is ready to install.",
                1, 1,
            ),
            (
                "Chinese",
                include_bytes!("../tests/ocr_bilingual_chinese.png"),
                "截图后可以直接提取文字\n请先选择需要识别的区域\n无需联网也能复制结果",
                0, 0,
            ),
        ];
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("dist/ocr");
        let content = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        for (name, png, expected, max_raw, max_content) in cases {
            let actual = recognize_in(&directory, &load_png(png), "zh-Hans", TIMEOUT).unwrap();
            let raw_errors = character_edits(expected, &actual);
            let content_errors = character_edits(&content(expected), &content(&actual));
            println!("{name}: {raw_errors}/{} raw character edits, {content_errors}/{} excluding whitespace",
                expected.chars().count(), content(expected).chars().count());
            assert_eq!(actual.lines().count(), expected.lines().count(), "{name}");
            assert!(
                raw_errors <= max_raw && content_errors <= max_content,
                "{name}: {actual}"
            );
        }
    }

    #[test]
    #[ignore = "Requires the published engine in dist/ocr; run scripts/prepare-ocr.ps1 first"]
    fn packaged_engine_reads_sparse_8k_text_in_spatial_order() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("dist/ocr");
        let crop = load_png(include_bytes!("../tests/ocr_8k.png"));
        assert_eq!(
            recognize_in(&directory, &crop, "en", TIMEOUT).unwrap(),
            "Small readable text\nCenter of the screen\nBottom right corner"
        );
    }

    #[test]
    #[ignore = "Requires the published engine in dist/ocr; run scripts/prepare-ocr.ps1 first"]
    fn packaged_engine_handles_two_lines_blank_image_and_timeout() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("dist/ocr");
        let mut crop = load_png(include_bytes!("../tests/ocr_sample.png"));
        assert_eq!(
            recognize_in(&directory, &crop, "en", TIMEOUT).unwrap(),
            "Screen capture\nPortable text"
        );
        crop.rgba.fill(255);
        assert_eq!(
            recognize_in(&directory, &crop, "en", TIMEOUT).unwrap_err(),
            NO_TEXT
        );
        assert!(recognize_in(&directory, &crop, "en", Duration::ZERO)
            .unwrap_err()
            .contains("超时"));
    }
}
