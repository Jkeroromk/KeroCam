//! Everything that talks to ffmpeg.exe.
//!
//! The recording pipeline never brings frames into system memory:
//! ddagrab (Desktop Duplication, D3D11 texture) -> scale_d3d11 (GPU) -> NVENC / AMF.

use crate::settings::VideoSettings;
use regex::Regex;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
pub const IDLE_PRIORITY_CLASS: u32 = 0x0000_0040;

/// Build a Command for ffmpeg with no console window and the given priority class.
pub fn command(ffmpeg: &Path, priority: u32) -> Command {
    let mut c = Command::new(ffmpeg);
    #[cfg(windows)]
    c.creation_flags(CREATE_NO_WINDOW | priority);
    #[cfg(not(windows))]
    let _ = priority;
    c.stdin(Stdio::null());
    c
}

/// A plain hidden command for other tools (nvidia-smi, explorer...).
pub fn hidden(program: &str) -> Command {
    let mut c = Command::new(program);
    #[cfg(windows)]
    c.creation_flags(CREATE_NO_WINDOW);
    c.stdin(Stdio::null());
    c
}

fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
}

fn works(p: &Path) -> bool {
    command(p, 0)
        .arg("-hide_banner")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Whether this ffmpeg still takes `-thread_queue_size` as an input option.
/// Newer builds moved it to the muxer and refuse it in front of `-i`, which
/// would make every recording fail to start. Probed once per ffmpeg path.
pub fn input_queue_supported(ffmpeg: &Path) -> bool {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, bool>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(v) = cache.lock().ok().and_then(|c| c.get(ffmpeg).copied()) {
        return v;
    }
    let ok = command(ffmpeg, 0)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-thread_queue_size",
            "64",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=48000",
            "-t",
            "0.05",
            "-f",
            "null",
            "-",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if let Ok(mut c) = cache.lock() {
        c.insert(ffmpeg.to_path_buf(), ok);
    }
    ok
}

/// Find a usable ffmpeg: explicit setting, next to the exe, ./bin, then PATH.
pub fn locate(explicit: Option<&str>) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(e) = explicit {
        if !e.trim().is_empty() {
            candidates.push(PathBuf::from(e.trim()));
        }
    }
    if let Some(d) = exe_dir() {
        candidates.push(d.join("ffmpeg.exe"));
        candidates.push(d.join("bin").join("ffmpeg.exe"));
    }
    candidates.push(PathBuf::from("ffmpeg.exe"));
    candidates.push(PathBuf::from("ffmpeg"));
    candidates.into_iter().find(|c| works(c))
}

pub fn run(ffmpeg: &Path, args: &[String], priority: u32) -> Result<Output, String> {
    command(ffmpeg, priority)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| crate::i18n::tr(format!("无法启动 ffmpeg: {e}"), format!("Couldn't start ffmpeg: {e}")))
}

pub fn run_ok(ffmpeg: &Path, args: &[String], priority: u32) -> Result<(), String> {
    let out = run(ffmpeg, args, priority)?;
    if out.status.success() {
        Ok(())
    } else {
        Err(tail(&String::from_utf8_lossy(&out.stderr), 8))
    }
}

pub fn tail(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join("\n")
}

fn s(v: &str) -> String {
    v.to_string()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FfmpegInfo {
    pub path: String,
    pub version: String,
    pub has_ddagrab: bool,
    pub has_scale_d3d11: bool,
}

pub fn info(ffmpeg: &Path) -> FfmpegInfo {
    let version = run(ffmpeg, &[s("-hide_banner"), s("-version")], 0)
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .to_string()
        })
        .unwrap_or_default();
    let filters = run(ffmpeg, &[s("-hide_banner"), s("-filters")], 0)
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    FfmpegInfo {
        path: ffmpeg.to_string_lossy().to_string(),
        version,
        has_ddagrab: filters.contains(" ddagrab "),
        has_scale_d3d11: filters.contains(" scale_d3d11 "),
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EncoderInfo {
    pub id: String,
    pub label: String,
    pub vendor: String,
    pub available: bool,
    /// Works only when the screen image is first copied to the CPU and
    /// converted there (some AMD drivers can't take the GPU texture directly).
    pub cpu_feed: bool,
}

/// The CPU fallback encoder: always works, but costs CPU, so recordings with
/// it are capped (see `effective_video`).
pub const SOFTWARE_ENCODER: &str = "libx264";

/// Encoders KeroCam can record with: (id, label, vendor). Software last.
///
/// No AV1: recordings are written as MPEG-TS segments, and ffmpeg can't read
/// AV1 back out of MPEG-TS (it comes back as an unknown data stream, so the
/// merge finds no video). See `recorder::repair_av1_segments`.
pub const ENCODERS: [(&str, &str, &str); 5] = [
    ("h264_nvenc", "H.264 (NVENC)", "nvidia"),
    ("hevc_nvenc", "HEVC / H.265 (NVENC)", "nvidia"),
    ("h264_amf", "H.264 (AMD AMF)", "amd"),
    ("hevc_amf", "HEVC (AMD AMF)", "amd"),
    (SOFTWARE_ENCODER, "H.264（CPU 软件编码）", "cpu"),
];

/// An encoder's label as shown: the software one is worded per language.
fn encoder_label(id: &str, label: &str) -> String {
    if id == SOFTWARE_ENCODER {
        crate::i18n::tr(label, "H.264 (CPU software)")
    } else {
        s(label)
    }
}

/// Largest frame side (width or height) an encoder takes. The H.264 hardware
/// encoders (NVENC, AMF) stop at 4096, so a 5120×1440 super-ultrawide screen
/// is too wide for them; HEVC and AV1 go to 8192. The software encoder is
/// capped to 720p anyway (see `effective_video`).
pub fn max_frame_side(encoder: &str) -> u32 {
    if encoder == SOFTWARE_ENCODER {
        8192
    } else if encoder.starts_with("h264") {
        4096
    } else {
        8192
    }
}

/// Whether an encoder can take frames of this size.
pub fn fits(encoder: &str, w: u32, h: u32) -> bool {
    let max = max_frame_side(encoder);
    w <= max && h <= max
}

fn vendor_of(encoder: &str) -> &'static str {
    if encoder.ends_with("_nvenc") {
        "nvidia"
    } else if encoder.ends_with("_amf") {
        "amd"
    } else if encoder == SOFTWARE_ENCODER {
        "cpu"
    } else {
        ""
    }
}

/// Whether KeroCam can record with this encoder (AV1 can't go into the
/// MPEG-TS segments; see `ENCODERS`).
pub fn recordable(encoder: &str) -> bool {
    ENCODERS.iter().any(|(id, _, _)| *id == encoder)
}

/// An encoder whose recordings the app's player can show, to leave HEVC (or
/// AV1, which can't be recorded): H.264 on the same GPU, else any working
/// H.264 hardware encoder, else the software one.
pub fn playable_encoder(current: &str, probed: Option<&[EncoderInfo]>) -> String {
    let vendor = vendor_of(current);
    let works = |id: &str| match probed {
        Some(p) => p.iter().any(|e| e.id == id && e.available),
        None => vendor_of(id) == vendor,
    };
    let pick = |codec: &str, same_vendor: bool| {
        ENCODERS
            .iter()
            .map(|(id, _, _)| *id)
            .filter(|id| *id != SOFTWARE_ENCODER && id.starts_with(codec))
            .filter(|id| !same_vendor || vendor_of(id) == vendor)
            .find(|id| works(id))
    };
    pick("h264", true)
        .or_else(|| pick("h264", false))
        .unwrap_or(SOFTWARE_ENCODER)
        .to_string()
}

/// Output size of the recording before any encoder limit (0×0 = unknown:
/// no screen picked).
pub fn output_size(v: &VideoSettings) -> (u32, u32) {
    let v = &effective_video(v);
    if v.monitor_width == 0 || v.monitor_height == 0 {
        return (0, 0);
    }
    let (_, _, sw, sh) = source_area(v);
    let cw = crop_width(v, sw, sh);
    let th = if v.height == 0 || v.height >= sh {
        sh
    } else {
        v.height
    };
    let tw = even(((cw as f64) * (th as f64) / (sh as f64)).round() as u32);
    (tw, even(th))
}

/// The screen area recorded (x, y, w, h): the game window when it's known and
/// fits on the monitor, else the whole monitor.
fn source_area(v: &VideoSettings) -> (u32, u32, u32, u32) {
    let (mw, mh) = (v.monitor_width, v.monitor_height);
    if let Some((x, y, w, h)) = v.window {
        if w > 0 && h > 0 && x + w <= mw && y + h <= mh {
            return (x, y, w, h);
        }
    }
    (0, 0, mw, mh)
}

/// Shrink a size (keeping its shape) until the encoder takes it.
pub fn fit_size(encoder: &str, w: u32, h: u32) -> (u32, u32) {
    if fits(encoder, w, h) {
        return (w, h);
    }
    let max = max_frame_side(encoder) as f64;
    let k = (max / w as f64).min(max / h as f64);
    (
        even((w as f64 * k).floor() as u32),
        even((h as f64 * k).floor() as u32),
    )
}

/// Width of the captured area: the full screen, or its 16:9 center.
fn crop_width(v: &VideoSettings, sw: u32, sh: u32) -> u32 {
    if v.aspect == "16:9" && (sw as u64) * 9 > (sh as u64) * 16 {
        even(sh * 16 / 9)
    } else {
        sw
    }
}

/// Pixel format an encoder wants when frames come from the CPU.
fn cpu_pix_fmt(encoder: &str) -> &'static str {
    if encoder == SOFTWARE_ENCODER {
        "yuv420p"
    } else {
        "nv12"
    }
}

fn try_encode(ffmpeg: &Path, input: &[String], encoder: &str) -> bool {
    let mut args = vec![s("-hide_banner"), s("-loglevel"), s("error")];
    args.extend(input.iter().cloned());
    args.extend([s("-frames:v"), s("10"), s("-c:v"), s(encoder)]);
    if encoder == SOFTWARE_ENCODER {
        args.extend([s("-preset"), s("ultrafast")]);
    }
    args.extend([s("-f"), s("null"), s("-")]);
    run(ffmpeg, &args, 0)
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Try a tiny real encode with each encoder.
///
/// With `monitor` (ddagrab available) the test frames come from the recording
/// screen itself, the same way the recording gets them. That matters:
/// - an encoder on another GPU (AMD AMF on a CPU's integrated graphics while
///   the screen hangs off an NVIDIA card) passes a synthetic test but can't
///   take the screen's frames ("SubmitInput() failed with error 18");
/// - some AMD drivers (e.g. Vega 6, 2022 driver) can't take the GPU texture
///   at all, but encode fine once the image is converted on the CPU. Those
///   are marked `cpu_feed` and recorded that way.
pub fn probe_encoders(ffmpeg: &Path, monitor: Option<u32>, gpu_scale: bool) -> Vec<EncoderInfo> {
    ENCODERS
        .iter()
        .map(|(id, label, vendor)| {
            let (available, cpu_feed) = match monitor {
                Some(m) => {
                    let gpu = || {
                        try_encode(
                            ffmpeg,
                            &[s("-filter_complex"), gpu_probe_filter(m, gpu_scale)],
                            id,
                        )
                    };
                    let cpu = || {
                        try_encode(
                            ffmpeg,
                            &[s("-filter_complex"), cpu_probe_filter(m, cpu_pix_fmt(id))],
                            id,
                        )
                    };
                    if *id == SOFTWARE_ENCODER {
                        (cpu(), true)
                    } else if gpu() {
                        (true, false)
                    } else if cpu() {
                        (true, true)
                    } else {
                        (false, false)
                    }
                }
                None => (
                    try_encode(
                        ffmpeg,
                        &[
                            s("-f"),
                            s("lavfi"),
                            s("-i"),
                            s("color=c=black:s=1280x720:r=30"),
                        ],
                        id,
                    ),
                    *id == SOFTWARE_ENCODER,
                ),
            };
            EncoderInfo {
                id: s(id),
                label: encoder_label(id, label),
                vendor: s(vendor),
                available,
                cpu_feed,
            }
        })
        .collect()
}

/// Test capture with frames kept on the GPU (like the normal recording).
fn gpu_probe_filter(monitor_index: u32, gpu_scale: bool) -> String {
    if gpu_scale {
        format!(
            "ddagrab=output_idx={monitor_index}:framerate=30:draw_mouse=0,scale_d3d11=width=1280:height=720:format=nv12"
        )
    } else {
        format!("ddagrab=output_idx={monitor_index}:framerate=30:draw_mouse=0")
    }
}

/// Test capture with the image copied to the CPU and converted there.
fn cpu_probe_filter(monitor_index: u32, pix: &str) -> String {
    format!(
        "ddagrab=output_idx={monitor_index}:framerate=30:draw_mouse=0,hwdownload,format=bgra,scale=1280:720,format={pix}"
    )
}

/// Lines ffmpeg prints when the encoder itself can't work with the frames or
/// can't start on this machine (as opposed to the capture being interrupted).
pub fn encoder_failed(log: &str) -> bool {
    [
        "SubmitInput() failed",
        "Error submitting video frame to the encoder",
        "Error while opening encoder",
        "Could not open encoder",
        "OpenEncodeSessionEx failed",
        "No capable devices found",
        "InitializeEncoder failed",
        "Failed to initialize encoder",
    ]
    .iter()
    .any(|m| log.contains(m))
}

/// Another encoder to try: one that worked in the probe (or, without a probe,
/// any we haven't tried yet), same codec first so the parts of one session
/// stay compatible.
///
/// `size` is the recording's frame size: encoders that can't take it are
/// skipped (H.264 hardware on a 5120-wide screen).
pub fn fallback_encoder(
    failed: &str,
    probed: Option<&[EncoderInfo]>,
    tried: &[String],
    size: Option<(u32, u32)>,
) -> Option<String> {
    let family = |id: &str| -> String {
        if id == SOFTWARE_ENCODER {
            s("h264")
        } else {
            id.split('_').next().unwrap_or("").to_string()
        }
    };
    let codec = family(failed);
    let all: Vec<EncoderInfo> = match probed {
        Some(p) => p.to_vec(),
        None => ENCODERS
            .iter()
            .map(|(id, label, vendor)| EncoderInfo {
                id: s(id),
                label: encoder_label(id, label),
                vendor: s(vendor),
                available: true,
                cpu_feed: *id == SOFTWARE_ENCODER,
            })
            .collect(),
    };
    let ok: Vec<&EncoderInfo> = all
        .iter()
        .filter(|e| e.available && e.id != failed && !tried.contains(&e.id))
        .filter(|e| match size {
            Some((w, h)) if w > 0 && h > 0 => fits(&e.id, w, h),
            _ => true,
        })
        .collect();
    // hardware first, same codec first; software H.264 is the last resort
    let hw: Vec<&&EncoderInfo> = ok.iter().filter(|e| e.id != SOFTWARE_ENCODER).collect();
    hw.iter()
        .find(|e| family(&e.id) == codec)
        .or_else(|| hw.iter().find(|e| family(&e.id) == "h264"))
        .or_else(|| hw.first())
        .map(|e| e.id.clone())
        .or_else(|| {
            ok.iter()
                .find(|e| e.id == SOFTWARE_ENCODER)
                .map(|e| e.id.clone())
        })
}

/// What the recording actually uses: the software encoder is capped to
/// 720p / 30 fps so a laptop CPU keeps up while a game runs.
pub fn effective_video(v: &VideoSettings) -> VideoSettings {
    let mut v = v.clone();
    if v.encoder == SOFTWARE_ENCODER {
        if v.height == 0 || v.height > 720 {
            v.height = 720;
        }
        if v.fps == 0 || v.fps > 30 {
            v.fps = 30;
        }
    }
    v
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorInfo {
    pub index: u32,
    pub width: u32,
    pub height: u32,
    pub thumbnail: String,
}

/// Enumerate DXGI outputs by grabbing one frame from each until ddagrab fails.
pub fn list_monitors(ffmpeg: &Path, thumb_dir: &Path) -> Vec<MonitorInfo> {
    let _ = std::fs::create_dir_all(thumb_dir);
    let re = Regex::new(r"\bs:(\d+)x(\d+)").unwrap();
    let mut out = Vec::new();
    for i in 0..6u32 {
        let thumb = thumb_dir.join(format!("monitor_{i}.jpg"));
        let args = vec![
            s("-hide_banner"),
            s("-loglevel"),
            s("info"),
            s("-y"),
            s("-filter_complex"),
            format!(
                "ddagrab=output_idx={i}:draw_mouse=0,hwdownload,format=bgra,showinfo,scale=640:-2"
            ),
            s("-frames:v"),
            s("1"),
            s("-q:v"),
            s("4"),
            thumb.to_string_lossy().to_string(),
        ];
        let Ok(o) = run(ffmpeg, &args, 0) else { break };
        if !o.status.success() {
            break;
        }
        let err = String::from_utf8_lossy(&o.stderr);
        let (w, h) = re
            .captures(&err)
            .map(|c| (c[1].parse().unwrap_or(0), c[2].parse().unwrap_or(0)))
            .unwrap_or((0, 0));
        out.push(MonitorInfo {
            index: i,
            width: w,
            height: h,
            thumbnail: thumb.to_string_lossy().to_string(),
        });
    }
    out
}

/// Current resolution of one monitor, as desktop duplication sees it.
pub fn monitor_size(ffmpeg: &Path, index: u32) -> Option<(u32, u32)> {
    let re = Regex::new(r"\bs:(\d+)x(\d+)").ok()?;
    let args = vec![
        s("-hide_banner"),
        s("-loglevel"),
        s("info"),
        s("-filter_complex"),
        format!("ddagrab=output_idx={index}:draw_mouse=0,hwdownload,format=bgra,showinfo"),
        s("-frames:v"),
        s("1"),
        s("-f"),
        s("null"),
        s("-"),
    ];
    let o = run(ffmpeg, &args, 0).ok()?;
    if !o.status.success() {
        return None;
    }
    let err = String::from_utf8_lossy(&o.stderr);
    let c = re.captures(&err)?;
    let (w, h): (u32, u32) = (c[1].parse().ok()?, c[2].parse().ok()?);
    (w > 0 && h > 0).then_some((w, h))
}

/// scale_d3d11 exists in many builds but fails on some driver / GPU combos
/// ("Failed to configure output pad"). Run a 3-frame test to find out.
pub fn probe_gpu_scale(ffmpeg: &Path, monitor_index: u32) -> bool {
    let args = vec![
        s("-hide_banner"),
        s("-loglevel"),
        s("error"),
        s("-filter_complex"),
        format!(
            "ddagrab=output_idx={monitor_index}:framerate=30:draw_mouse=0,scale_d3d11=width=1280:height=720:format=nv12,hwdownload,format=nv12"
        ),
        s("-frames:v"),
        s("3"),
        // no hardware encoder here: this only tests the scaler, on any GPU
        s("-c:v"),
        s("rawvideo"),
        s("-f"),
        s("null"),
        s("-"),
    ];
    run(ffmpeg, &args, 0)
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Duration of a media file in seconds (parsed from `ffmpeg -i`).
pub fn probe_duration(ffmpeg: &Path, file: &Path) -> Option<f64> {
    let o = run(
        ffmpeg,
        &[
            s("-hide_banner"),
            s("-i"),
            file.to_string_lossy().to_string(),
        ],
        0,
    )
    .ok()?;
    let err = String::from_utf8_lossy(&o.stderr);
    let re = Regex::new(r"Duration: (\d+):(\d+):(\d+(?:\.\d+)?)").ok()?;
    let c = re.captures(&err)?;
    let h: f64 = c[1].parse().ok()?;
    let m: f64 = c[2].parse().ok()?;
    let sec: f64 = c[3].parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + sec)
}

fn even(v: u32) -> u32 {
    v - (v % 2)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapturePlan {
    pub filter: String,
    pub out_width: u32,
    pub out_height: u32,
}

/// Build the capture filter for the recording.
///
/// Normally the frames stay on the GPU the whole way (ddagrab -> scale_d3d11
/// -> hardware encoder). With `cpu_feed` the image is copied to the CPU and
/// scaled / converted there: needed by the software encoder and by hardware
/// encoders whose driver can't take the GPU texture.
pub fn capture_plan(v: &VideoSettings, has_scale_d3d11: bool, cpu_feed: bool) -> CapturePlan {
    let v = &effective_video(v);
    let fps = if v.fps == 0 { 60 } else { v.fps };
    let mut f = format!(
        "ddagrab=output_idx={}:framerate={}:draw_mouse=0",
        v.monitor_index, fps
    );
    let pix = cpu_pix_fmt(&v.encoder);
    if v.monitor_width == 0 || v.monitor_height == 0 {
        if cpu_feed {
            f.push_str(&format!(",hwdownload,format=bgra,format={pix}"));
        } else if has_scale_d3d11 {
            f.push_str(",scale_d3d11=format=nv12");
        }
        return CapturePlan {
            filter: f,
            out_width: 0,
            out_height: 0,
        };
    }
    // only the game window (when it doesn't fill the screen) and the optional
    // 16:9 center crop of it, both cut out by ddagrab itself (no copy)
    let (ax, ay, sw, sh) = source_area(v);
    let cw = crop_width(v, sw, sh);
    if (ax, ay, cw, sh) != (0, 0, v.monitor_width, v.monitor_height) {
        let ox = ax + (sw - cw) / 2;
        f.push_str(&format!(
            ":video_size={}x{}:offset_x={}:offset_y={}",
            cw, sh, ox, ay
        ));
    }
    let th = if v.height == 0 || v.height >= sh {
        sh
    } else {
        v.height
    };
    let tw = even(((cw as f64) * (th as f64) / (sh as f64)).round() as u32);
    let th = even(th);
    // too big for the encoder (H.264 hardware stops at 4096 wide): scale the
    // picture down to fit instead of letting the encoder refuse every frame
    let (tw, th) = fit_size(&v.encoder, tw, th);
    // a later part of the session keeps the size the session started with
    let (tw, th) = match v.out_size {
        Some((w, h)) if w > 0 && h > 0 => (w, h),
        _ => (tw, th),
    };
    if cpu_feed {
        f.push_str(",hwdownload,format=bgra");
        if th != sh || tw != cw {
            f.push_str(&format!(",scale={tw}:{th}:flags=bilinear"));
        }
        f.push_str(&format!(",format={pix}"));
        CapturePlan {
            filter: f,
            out_width: tw,
            out_height: th,
        }
    } else if has_scale_d3d11 {
        if th == sh && tw == cw {
            f.push_str(",scale_d3d11=format=nv12");
        } else {
            f.push_str(&format!(
                ",scale_d3d11=width={}:height={}:format=nv12",
                tw, th
            ));
        }
        CapturePlan {
            filter: f,
            out_width: tw,
            out_height: th,
        }
    } else {
        CapturePlan {
            filter: f,
            out_width: cw,
            out_height: sh,
        }
    }
}

/// Encoder arguments for the live recording.
pub fn encoder_args(encoder: &str, bitrate_mbps: u32, fps: u32) -> Vec<String> {
    let b = bitrate_mbps.max(2);
    let gop = (fps.max(30) * 2).to_string();
    let mut a: Vec<String> = vec![s("-c:v"), s(encoder)];
    if encoder.ends_with("_nvenc") {
        let cq = if encoder.starts_with("h264") {
            "23"
        } else if encoder.starts_with("hevc") {
            "26"
        } else {
            "30"
        };
        a.extend([
            s("-preset"),
            s("p4"),
            s("-tune"),
            s("hq"),
            s("-rc"),
            s("vbr"),
            s("-cq"),
            s(cq),
            s("-b:v"),
            format!("{}M", b),
            s("-maxrate"),
            format!("{}M", b * 3 / 2),
            s("-bufsize"),
            format!("{}M", b * 2),
        ]);
    } else if encoder.ends_with("_amf") {
        a.extend([
            s("-usage"),
            s("transcoding"),
            s("-quality"),
            s("balanced"),
            s("-rc"),
            s("vbr_peak"),
            s("-b:v"),
            format!("{}M", b),
            s("-maxrate"),
            format!("{}M", b * 3 / 2),
        ]);
    } else if encoder == SOFTWARE_ENCODER {
        // live capture on a CPU that's also running the game: fast preset,
        // bitrate capped like the hardware encoders
        a.extend([
            s("-preset"),
            s("superfast"),
            s("-crf"),
            s("23"),
            s("-maxrate"),
            format!("{}M", b),
            s("-bufsize"),
            format!("{}M", b * 2),
        ]);
    } else {
        a.extend([s("-b:v"), format!("{}M", b)]);
    }
    a.extend([s("-g"), gop]);
    a
}

/// Encoder arguments for exports (quality first, not live).
pub fn export_encoder_args(encoder: &str) -> Vec<String> {
    if encoder.ends_with("_nvenc") {
        vec![
            s("-c:v"),
            s("h264_nvenc"),
            s("-preset"),
            s("p5"),
            s("-rc"),
            s("vbr"),
            s("-cq"),
            s("20"),
            s("-b:v"),
            s("0"),
            s("-maxrate"),
            s("60M"),
            s("-bufsize"),
            s("120M"),
            s("-profile:v"),
            s("high"),
        ]
    } else if encoder.ends_with("_amf") {
        vec![
            s("-c:v"),
            s("h264_amf"),
            s("-quality"),
            s("quality"),
            s("-rc"),
            s("cqp"),
            s("-qp_i"),
            s("20"),
            s("-qp_p"),
            s("22"),
        ]
    } else {
        vec![
            s("-c:v"),
            s("libx264"),
            s("-preset"),
            s("veryfast"),
            s("-crf"),
            s("20"),
        ]
    }
}

/// Read GPU name via nvidia-smi, falling back to WMI through PowerShell.
pub fn gpu_name() -> String {
    if let Ok(o) = hidden("nvidia-smi")
        .args(["--query-gpu=name,driver_version", "--format=csv,noheader"])
        .output()
    {
        if o.status.success() {
            let t = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if !t.is_empty() {
                let mut parts = t.lines().next().unwrap_or("").split(',');
                let name = parts.next().unwrap_or("").trim().to_string();
                let drv = parts.next().unwrap_or("").trim().to_string();
                return if drv.is_empty() {
                    name
                } else {
                    crate::i18n::tr(format!("{name}（驱动 {drv}）"), format!("{name} (driver {drv})"))
                };
            }
        }
    }
    if let Ok(o) = hidden("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "(Get-CimInstance Win32_VideoController | Select-Object -ExpandProperty Name) -join ' / '",
        ])
        .output()
    {
        let t = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if !t.is_empty() {
            return t;
        }
    }
    crate::i18n::tr("未知显卡", "Unknown GPU")
}

#[cfg(test)]
mod size_tests {
    use super::*;

    fn wide(encoder: &str) -> VideoSettings {
        VideoSettings {
            monitor_width: 5120,
            monitor_height: 1440,
            height: 0,
            fps: 60,
            encoder: encoder.into(),
            aspect: "native".into(),
            ..Default::default()
        }
    }

    fn probed(ids: &[&str]) -> Vec<EncoderInfo> {
        ENCODERS
            .iter()
            .map(|(id, label, vendor)| EncoderInfo {
                id: s(id),
                label: s(label),
                vendor: s(vendor),
                available: ids.contains(id),
                cpu_feed: false,
            })
            .collect()
    }

    #[test]
    fn h264_hardware_stops_at_4096() {
        assert!(!fits("h264_nvenc", 5120, 1440));
        assert!(!fits("h264_amf", 5120, 1440));
        assert!(fits("hevc_nvenc", 5120, 1440));
        assert!(fits("av1_nvenc", 5120, 1440));
        assert!(fits("h264_nvenc", 3840, 2160));
    }

    #[test]
    fn av1_is_never_recorded() {
        assert!(!recordable("av1_nvenc"));
        assert!(!recordable("av1_amf"));
        assert!(recordable("h264_nvenc"));
        assert!(recordable("libx264"));
    }

    #[test]
    fn leaving_hevc_or_av1_goes_to_h264_on_the_same_card() {
        let p = probed(&["h264_nvenc", "hevc_nvenc", "h264_amf", "libx264"]);
        assert_eq!(playable_encoder("hevc_nvenc", Some(&p)), "h264_nvenc");
        assert_eq!(playable_encoder("av1_nvenc", Some(&p)), "h264_nvenc");
        assert_eq!(playable_encoder("av1_nvenc", None), "h264_nvenc");
        assert_eq!(playable_encoder("av1_amf", None), "h264_amf");
        let p = probed(&["hevc_nvenc", "h264_amf", "libx264"]);
        assert_eq!(playable_encoder("hevc_nvenc", Some(&p)), "h264_amf");
        assert_eq!(playable_encoder("hevc_nvenc", Some(&probed(&[]))), "libx264");
    }

    #[test]
    fn too_wide_picture_is_scaled_to_fit() {
        let plan = capture_plan(&wide("h264_nvenc"), true, false);
        assert_eq!((plan.out_width, plan.out_height), (4096, 1152));
        assert!(plan.filter.contains("scale_d3d11=width=4096:height=1152"));
        let plan = capture_plan(&wide("hevc_nvenc"), true, false);
        assert_eq!((plan.out_width, plan.out_height), (5120, 1440));
        assert_eq!(output_size(&wide("h264_nvenc")), (5120, 1440));
    }

    #[test]
    fn game_window_is_recorded_at_its_own_size() {
        // 3440×1440 borderless window centred on the 5120×1440 desktop
        let mut v = wide("h264_nvenc");
        v.window = Some((840, 0, 3440, 1440));
        let plan = capture_plan(&v, true, false);
        assert_eq!((plan.out_width, plan.out_height), (3440, 1440));
        assert!(plan.filter.contains(":video_size=3440x1440:offset_x=840:offset_y=0"));
        assert_eq!(output_size(&v), (3440, 1440));
        // 16:9 inside the window
        v.aspect = "16:9".into();
        let plan = capture_plan(&v, true, false);
        assert!(plan.filter.contains(":video_size=2560x1440:offset_x=1280:offset_y=0"));
        // a window that doesn't fit the monitor is ignored
        let mut v = wide("h264_nvenc");
        v.window = Some((4000, 0, 3440, 1440));
        assert_eq!(output_size(&v), (5120, 1440));
        // a window filling the screen needs no crop
        let mut v = wide("hevc_nvenc");
        v.window = Some((0, 0, 5120, 1440));
        assert!(!capture_plan(&v, true, false).filter.contains("video_size"));
    }

    #[test]
    fn later_parts_keep_the_session_size() {
        let mut v = wide("h264_nvenc");
        v.window = Some((0, 0, 2560, 1440));
        v.out_size = Some((3440, 1440));
        let plan = capture_plan(&v, true, false);
        assert_eq!((plan.out_width, plan.out_height), (3440, 1440));
        assert!(plan.filter.contains("scale_d3d11=width=3440:height=1440"));
    }

    #[test]
    fn fallback_skips_encoders_too_small_for_the_screen() {
        let p = probed(&["h264_nvenc", "hevc_nvenc", "h264_amf", "libx264"]);
        let next = fallback_encoder("h264_nvenc", Some(&p), &[], Some((5120, 1440)));
        assert_eq!(next.as_deref(), Some("hevc_nvenc"));
        // a normal screen keeps the old order (same codec first)
        let p = probed(&["h264_nvenc", "hevc_nvenc", "h264_amf", "libx264"]);
        let next = fallback_encoder("h264_nvenc", Some(&p), &[], Some((2560, 1440)));
        assert_eq!(next.as_deref(), Some("h264_amf"));
    }
}
