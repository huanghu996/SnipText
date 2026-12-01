use crate::capture::Crop;
use base64::{engine::general_purpose::STANDARD, write::EncoderWriter};
use serde_json::Value;
use std::{
    env,
    io::{BufRead, BufReader, BufWriter, Write},
    mem::{size_of, zeroed},
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    ptr::null,
    sync::mpsc,
    thread,
    time::Duration,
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

const TIMEOUT: Duration = Duration::from_secs(60);
const NO_TEXT: &str = "选区里没有识别到文字。请尝试只框选需要的段落。";

pub fn recognize(crop: &Crop, lang: &str) -> Result<String, String> {
    let exe = env::current_exe().map_err(|e| format!("无法找到程序目录：{e}"))?;
    let directory = exe.parent().ok_or("无法找到程序目录。")?.join("ocr");
    recognize_in(&directory, crop, lang, TIMEOUT)
}

fn recognize_in(
    directory: &Path,
    crop: &Crop,
    lang: &str,
    timeout: Duration,
) -> Result<String, String> {
    let expected = (crop.width as usize)
        .checked_mul(crop.height as usize)
        .and_then(|n| n.checked_mul(4));
    if crop.width == 0 || crop.height == 0 || expected != Some(crop.rgba.len()) {
        return Err("截图像素数据无效。".into());
    }
    let profile = model_profile(lang)?;
    let job = Job::new()?;
    let mut worker = Command::new(directory.join("RapidOCR-json.exe"))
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
        .map_err(|e| format!("无法启动离线 OCR。请确认程序旁的 ocr 文件夹完整。{e}"))?;
    if let Err(e) = job.assign(&worker) {
        let _ = worker.kill();
        let _ = worker.wait();
        return Err(e);
    }
    let input = worker.stdin.take().expect("piped stdin");
    let output = worker.stdout.take().expect("piped stdout");

    thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        scope.spawn(move || {
            let _ = tx.send(exchange(input, output, crop));
        });
        let result = match rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err("OCR 超时，已结束本次识别。请缩小选区后重试。".into())
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("OCR 工作线程意外退出。".into()),
        };
        // v0.2.0 keeps reading and writing errors on stdin EOF. Always terminate it.
        drop(job);
        let _ = worker.kill();
        let _ = worker.wait();
        result
    })
}

fn exchange(input: ChildStdin, output: ChildStdout, crop: &Crop) -> Result<String, String> {
    let mut output = BufReader::new(output);
    let mut line = String::new();
    loop {
        read_worker_line(&mut output, &mut line)?;
        if line.trim_end() == "OCR init completed." {
            break;
        }
    }
    let mut input = BufWriter::new(input);
    let io_error = |e| format!("无法发送截图给 OCR：{e}");
    input.write_all(br#"{"image_base64":""#).map_err(io_error)?;
    {
        let mut base64 = EncoderWriter::new(&mut input, &STANDARD);
        {
            let mut png = png::Encoder::new(&mut base64, crop.width, crop.height);
            png.set_color(png::ColorType::Rgba);
            png.set_depth(png::BitDepth::Eight);
            png.set_compression(png::Compression::Fast);
            let mut writer = png
                .write_header()
                .map_err(|e| format!("无法创建截图 PNG：{e}"))?;
            writer
                .write_image_data(&crop.rgba)
                .map_err(|e| format!("无法编码截图：{e}"))?;
            writer
                .finish()
                .map_err(|e| format!("无法完成截图编码：{e}"))?;
        }
        base64.finish().map_err(io_error)?;
    }
    input
        .write_all(b"\"}\n")
        .and_then(|_| input.flush())
        .map_err(io_error)?;
    read_worker_line(&mut output, &mut line)?;
    parse_result(&line)
}

fn read_worker_line(reader: &mut BufReader<ChildStdout>, line: &mut String) -> Result<(), String> {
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

fn model_profile(lang: &str) -> Result<[(&'static str, &'static str); 3], String> {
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
    Ok([("det", det), ("rec", rec), ("keys", keys)])
}

fn parse_result(line: &str) -> Result<String, String> {
    let json: Value = serde_json::from_str(line).map_err(|_| "OCR 返回了无法读取的结果。")?;
    match json["code"].as_u64() {
        Some(100) => {
            let blocks = json["data"].as_array().ok_or("OCR 返回了无效的文字块。")?;
            let mut lines: Vec<_> = blocks
                .iter()
                .filter_map(|block| {
                    let text = block["text"].as_str()?.trim();
                    if text.is_empty() {
                        return None;
                    }
                    let point = &block["box"][0];
                    Some((
                        point[1].as_i64().unwrap_or(0),
                        point[0].as_i64().unwrap_or(0),
                        text,
                    ))
                })
                .collect();
            lines.sort_by_key(|&(y, x, _)| (y, x));
            if lines.is_empty() {
                return Err(NO_TEXT.into());
            }
            Ok(lines
                .into_iter()
                .map(|(_, _, text)| text)
                .collect::<Vec<_>>()
                .join("\n"))
        }
        Some(101) => Err(NO_TEXT.into()),
        Some(code) => Err(format!("离线 OCR 识别失败（错误码 {code}）。")),
        None => Err("OCR 返回了无效的状态码。".into()),
    }
}

// Terminate the engine even if the tray process is closed during recognition.
struct Job(HANDLE);

impl Job {
    fn new() -> Result<Self, String> {
        unsafe {
            let handle = CreateJobObjectW(null(), null());
            if handle.is_null() {
                return Err(format!(
                    "无法创建 OCR 作业：{}",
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
                    "无法配置 OCR 作业：{}",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(job)
        }
    }

    fn assign(&self, child: &Child) -> Result<(), String> {
        if unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle()) } == 0 {
            return Err(format!(
                "无法管理 OCR 进程：{}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }
}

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
    fn result_retains_reading_order_and_reports_empty_input() {
        let response = r#"{"code":100,"data":[{"text":"second","box":[[12,72]]},{"text":"first","box":[[14,10]]}]}"#;
        assert_eq!(parse_result(response).unwrap(), "first\nsecond");
        assert_eq!(parse_result(r#"{"code":101}"#).unwrap_err(), NO_TEXT);
        assert!(parse_result("garbled").is_err());
        assert!(model_profile("unknown").is_err());
    }

    #[test]
    #[ignore = "Requires the published engine in dist/ocr; run scripts/prepare-ocr.ps1 first"]
    fn packaged_engine_handles_two_lines_blank_image_and_timeout() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("dist/ocr");
        let png = include_bytes!("../tests/ocr_sample.png");
        let mut reader = png::Decoder::new(&png[..]).read_info().unwrap();
        let mut rgba = vec![0; reader.output_buffer_size()];
        let frame = reader.next_frame(&mut rgba).unwrap();
        assert_eq!(frame.color_type, png::ColorType::Rgba);
        let mut crop = Crop {
            width: frame.width,
            height: frame.height,
            rgba,
        };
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
