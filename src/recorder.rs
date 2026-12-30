//! Standalone Windows Screen Recorder:
//! - MP4 (H.264 video + optional WASAPI system loopback AAC audio) via native Windows Media Foundation (`IMFSinkWriter`)
//! - Animated GIF via pure-Rust `image::codecs::gif::GifEncoder`
//! Zero external FFmpeg binaries or third-party DLLs required.

use std::fs::File;
use std::io::BufWriter;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, Frame, RgbaImage};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, Ellipse,
    EndPaint, FillRect, InvalidateRect, RoundRect, SelectObject, SetBkMode, SetTextColor,
    DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_VCENTER, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
};
use windows::Win32::Media::MediaFoundation::{
    IMFSinkWriter, MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreateSample, MFCreateSinkWriterFromURL, MFMediaType_Audio, MFMediaType_Video, MFShutdown,
    MFStartup, MFVideoFormat_H264, MFVideoFormat_RGB32, MFVideoInterlace_Progressive,
    MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_VERSION, MFSTARTUP_FULL,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_F9};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetSystemMetrics,
    PeekMessageW, PostMessageW, RegisterClassW, SetWindowDisplayAffinity, TranslateMessage,
    CS_HREDRAW, CS_VREDRAW, MSG, PM_REMOVE, SM_CXVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, WDA_EXCLUDEFROMCAPTURE, WM_CLOSE, WM_DESTROY, WM_LBUTTONDOWN, WM_PAINT,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

use crate::capture::{CaptureBackend, StreamFrame};
use crate::export::{default_save_dir, default_timestamp_filename};
use crate::i18n::tr;
use crate::types::{CapturedImage, RectI32};

const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordFormat {
    Mp4,
    Gif,
}

#[derive(Debug, Clone)]
pub struct RecordConfig {
    pub format: RecordFormat,
    pub fps: u32,
    pub capture_audio: bool,
    pub delay_secs: u32,
    pub output_path: Option<PathBuf>,
}

impl RecordConfig {
    pub fn mp4_default() -> Self {
        Self {
            format: RecordFormat::Mp4,
            fps: 30,
            capture_audio: true,
            delay_secs: 0,
            output_path: None,
        }
    }

    pub fn gif_default() -> Self {
        Self {
            format: RecordFormat::Gif,
            fps: 12,
            capture_audio: false,
            delay_secs: 0,
            output_path: None,
        }
    }

    pub fn with_delay(mut self, delay_secs: u32) -> Self {
        self.delay_secs = delay_secs.min(60);
        self
    }

    pub fn effective_delay_secs(&self) -> u32 {
        self.delay_secs.min(60)
    }
}

#[derive(Debug, Clone)]
pub struct RecordResult {
    pub path: PathBuf,
    pub duration_secs: f32,
    pub frame_count: u64,
    pub has_audio: bool,
}

fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

/// Native Windows Media Foundation MP4 (H.264 + optional AAC) writer.
pub struct Mp4Writer {
    writer: IMFSinkWriter,
    video_stream: u32,
    audio_stream: Option<u32>,
    width: u32,
    height: u32,
    frame_duration_100ns: i64,
    video_frames: u64,
    audio_samples_written: u64,
    mf_started: bool,
}

impl Mp4Writer {
    pub fn create(
        path: &Path,
        raw_width: u32,
        raw_height: u32,
        fps: u32,
        enable_audio: bool,
    ) -> Result<Self> {
        // H.264 requires even dimensions >= 16.
        let width = (raw_width & !1).max(16);
        let height = (raw_height & !1).max(16);
        let fps = fps.clamp(5, 60);

        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }

        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL).context("MFStartup failed")?;
        }

        let wide_path: Vec<u16> = path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let writer = unsafe {
            MFCreateSinkWriterFromURL(PCWSTR(wide_path.as_ptr()), None, None)
                .context("MFCreateSinkWriterFromURL failed")?
        };

        let video_stream = unsafe {
            // Output type: H.264
            let out_type = MFCreateMediaType()?;
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            let bitrate = ((width as u64) * (height as u64) * 6).clamp(2_000_000, 16_000_000) as u32;
            out_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            out_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))?;
            out_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))?;
            out_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))?;
            let idx = writer
                .AddStream(&out_type)
                .context("AddStream(H264) failed")?;

            // Input type: RGB32 (bottom-up BGRA)
            let in_type = MFCreateMediaType()?;
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))?;
            in_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))?;
            in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))?;
            writer
                .SetInputMediaType(idx, &in_type, None)
                .context("SetInputMediaType(RGB32) failed")?;
            idx
        };

        let audio_stream = if enable_audio {
            unsafe {
                (|| -> Result<u32> {
                    let out_a = MFCreateMediaType()?;
                    out_a.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                    out_a.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
                    out_a.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                    out_a.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)?;
                    out_a.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                    out_a.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)?; // 192 kbps
                    let aidx = writer.AddStream(&out_a)?;

                    let in_a = MFCreateMediaType()?;
                    in_a.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                    in_a.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
                    in_a.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                    in_a.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)?;
                    in_a.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                    in_a.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
                    in_a.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48_000 * 4)?;
                    writer.SetInputMediaType(aidx, &in_a, None)?;
                    Ok(aidx)
                })()
                .ok()
            }
        } else {
            None
        };

        unsafe {
            writer
                .BeginWriting()
                .context("IMFSinkWriter::BeginWriting failed")?;
        }

        Ok(Self {
            writer,
            video_stream,
            audio_stream,
            width,
            height,
            frame_duration_100ns: 10_000_000 / (fps as i64),
            video_frames: 0,
            audio_samples_written: 0,
            mf_started: true,
        })
    }

    pub fn has_audio(&self) -> bool {
        self.audio_stream.is_some()
    }

    /// Write one RGBA frame at timestamp `timestamp_100ns` (bottom-up RGB32 conversion).
    pub fn write_video_frame(&mut self, img: &CapturedImage, timestamp_100ns: i64) -> Result<()> {
        let w = self.width as usize;
        let h = self.height as usize;
        let buf_len = (w * h * 4) as u32;

        unsafe {
            let buffer = MFCreateMemoryBuffer(buf_len)?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;

            let dst = std::slice::from_raw_parts_mut(ptr, buf_len as usize);
            let copy_w = w.min(img.width as usize);
            let copy_h = h.min(img.height as usize);
            let src_stride = (img.width as usize) * 4;
            let dst_stride = w * 4;

            // Convert RGBA top-down -> RGB32 (BGRA) bottom-up expected by H.264 MFT
            for y in 0..copy_h {
                let src_row = y * src_stride;
                let dst_row = (h - 1 - y) * dst_stride;
                for x in 0..copy_w {
                    let si = src_row + x * 4;
                    let di = dst_row + x * 4;
                    dst[di] = img.rgba[si + 2]; // B
                    dst[di + 1] = img.rgba[si + 1]; // G
                    dst[di + 2] = img.rgba[si]; // R
                    dst[di + 3] = 255;
                }
            }

            buffer.Unlock()?;
            buffer.SetCurrentLength(buf_len)?;

            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(timestamp_100ns)?;
            sample.SetSampleDuration(self.frame_duration_100ns)?;

            self.writer
                .WriteSample(self.video_stream, &sample)
                .context("WriteSample(video) failed")?;
        }

        self.video_frames += 1;
        Ok(())
    }

    /// Write interleaved 48kHz stereo 16-bit PCM audio frames.
    pub fn write_audio_pcm(&mut self, stereo_i16: &[i16]) -> Result<()> {
        let Some(a_stream) = self.audio_stream else {
            return Ok(());
        };
        if stereo_i16.is_empty() {
            return Ok(());
        }
        let frames = (stereo_i16.len() / 2) as u64;
        if frames == 0 {
            return Ok(());
        }
        let byte_len = (frames * 4) as u32;
        let ts_100ns = (self.audio_samples_written * 10_000_000 / 48_000) as i64;
        let dur_100ns = (frames * 10_000_000 / 48_000) as i64;

        unsafe {
            let buffer = MFCreateMemoryBuffer(byte_len)?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            std::ptr::copy_nonoverlapping(stereo_i16.as_ptr() as *const u8, ptr, byte_len as usize);
            buffer.Unlock()?;
            buffer.SetCurrentLength(byte_len)?;

            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(ts_100ns)?;
            sample.SetSampleDuration(dur_100ns)?;

            self.writer.WriteSample(a_stream, &sample)?;
        }

        self.audio_samples_written += frames;
        Ok(())
    }

    pub fn finish(mut self) -> Result<u64> {
        unsafe {
            self.writer
                .Finalize()
                .context("IMFSinkWriter::Finalize failed")?;
            if self.mf_started {
                let _ = MFShutdown();
                self.mf_started = false;
            }
        }
        Ok(self.video_frames)
    }
}

impl Drop for Mp4Writer {
    fn drop(&mut self) {
        if self.mf_started {
            unsafe {
                let _ = MFShutdown();
            }
            self.mf_started = false;
        }
    }
}

/// Pure-Rust Animated GIF writer (auto-scales wide captures to <= 960px for crisp shareable files).
pub struct GifWriter {
    encoder: GifEncoder<BufWriter<File>>,
    target_w: u32,
    target_h: u32,
    delay_ms: u32,
    frame_count: u64,
}

impl GifWriter {
    pub fn create(path: &Path, src_w: u32, src_h: u32, fps: u32) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        let max_dim = 960u32;
        let (target_w, target_h) = if src_w > max_dim || src_h > max_dim {
            let scale = (max_dim as f32 / src_w.max(1) as f32)
                .min(max_dim as f32 / src_h.max(1) as f32);
            (
                ((src_w as f32 * scale).round() as u32).max(16),
                ((src_h as f32 * scale).round() as u32).max(16),
            )
        } else {
            (src_w.max(16), src_h.max(16))
        };

        let file = File::create(path)
            .with_context(|| format!("Failed to create GIF file {}", path.display()))?;
        let mut encoder = GifEncoder::new_with_speed(BufWriter::new(file), 10);
        encoder
            .set_repeat(Repeat::Infinite)
            .context("GifEncoder::set_repeat failed")?;

        let delay_ms = (1000 / fps.clamp(4, 24)).max(40);
        Ok(Self {
            encoder,
            target_w,
            target_h,
            delay_ms,
            frame_count: 0,
        })
    }

    pub fn write_frame(&mut self, img: &CapturedImage) -> Result<()> {
        let rgba = if img.width == self.target_w && img.height == self.target_h {
            RgbaImage::from_raw(img.width, img.height, img.rgba.clone())
                .ok_or_else(|| anyhow!("Invalid RGBA buffer"))?
        } else {
            downscale_rgba(img, self.target_w, self.target_h)
        };
        let frame = Frame::from_parts(
            rgba,
            0,
            0,
            Delay::from_numer_denom_ms(self.delay_ms, 1),
        );
        self.encoder.encode_frame(frame)?;
        self.frame_count += 1;
        Ok(())
    }

    pub fn finish(self) -> u64 {
        self.frame_count
    }
}

fn downscale_rgba(img: &CapturedImage, dst_w: u32, dst_h: u32) -> RgbaImage {
    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    for dy in 0..dst_h {
        let sy = ((dy as u64) * (img.height as u64) / (dst_h as u64)).min(img.height as u64 - 1) as u32;
        for dx in 0..dst_w {
            let sx = ((dx as u64) * (img.width as u64) / (dst_w as u64)).min(img.width as u64 - 1) as u32;
            let si = ((sy * img.width + sx) * 4) as usize;
            let di = ((dy * dst_w + dx) * 4) as usize;
            out[di..di + 4].copy_from_slice(&img.rgba[si..si + 4]);
        }
    }
    RgbaImage::from_raw(dst_w, dst_h, out).unwrap()
}

/// Spawns a background WASAPI loopback audio capture thread that pushes 48kHz stereo PCM16 chunks.
fn spawn_wasapi_loopback(
    stop_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    pcm_queue: Arc<Mutex<Vec<i16>>>,
) -> Option<thread::JoinHandle<()>> {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();
    let thread_stop = stop_flag.clone();

    let handle = thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let init_res = (|| -> Result<(IAudioClient, IAudioCaptureClient, u32, u16, u16, bool)> {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let fmt_ptr = client.GetMixFormat()?;
            let fmt: WAVEFORMATEX = *fmt_ptr;
            let sample_rate = fmt.nSamplesPerSec;
            let channels = fmt.nChannels;
            let bits = fmt.wBitsPerSample;

            let is_float = if fmt.wFormatTag == WAVE_FORMAT_IEEE_FLOAT_TAG {
                true
            } else if fmt.wFormatTag == WAVE_FORMAT_EXTENSIBLE_TAG {
                let ext = &*(fmt_ptr as *const WAVEFORMATEXTENSIBLE);
                // KSDATAFORMAT_SUBTYPE_IEEE_FLOAT starts with 0x00000003
                ext.SubFormat.data1 == 3
            } else {
                false
            };

            let buffer_dur_100ns = 1_000_000; // 100ms
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                buffer_dur_100ns,
                0,
                fmt_ptr,
                None,
            )?;
            CoTaskMemFree(Some(fmt_ptr as *const _));

            let capture: IAudioCaptureClient = client.GetService()?;
            client.Start()?;
            Ok((client, capture, sample_rate, channels, bits, is_float))
        })();

        let Ok((client, capture, src_rate, src_ch, src_bits, is_float)) = init_res else {
            let _ = ready_tx.send(false);
            return;
        };
        let _ = ready_tx.send(true);

        while !thread_stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(12));
            loop {
                let Ok(pkt_len) = capture.GetNextPacketSize() else {
                    break;
                };
                if pkt_len == 0 {
                    break;
                }
                let mut data_ptr: *mut u8 = std::ptr::null_mut();
                let mut num_frames = 0u32;
                let mut flags = 0u32;
                if capture
                    .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                    .is_err()
                {
                    break;
                }

                if !paused_flag.load(Ordering::Relaxed) && num_frames > 0 {
                    let silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0;
                    let stereo_src = decode_to_stereo_i16(
                        data_ptr,
                        num_frames as usize,
                        src_ch as usize,
                        src_bits,
                        is_float,
                        silent,
                    );
                    let resampled = resample_stereo_i16(&stereo_src, src_rate, 48_000);
                    if let Ok(mut q) = pcm_queue.lock() {
                        q.extend_from_slice(&resampled);
                    }
                }
                let _ = capture.ReleaseBuffer(num_frames);
            }
        }
        let _ = client.Stop();
    });

    match ready_rx.recv_timeout(Duration::from_millis(400)) {
        Ok(true) => Some(handle),
        _ => {
            stop_flag.store(true, Ordering::SeqCst);
            let _ = handle.join();
            None
        }
    }
}

unsafe fn decode_to_stereo_i16(
    ptr: *const u8,
    frames: usize,
    channels: usize,
    bits: u16,
    is_float: bool,
    silent: bool,
) -> Vec<i16> {
    let mut out = vec![0i16; frames * 2];
    if silent || ptr.is_null() || channels == 0 {
        return out;
    }
    if is_float && bits == 32 {
        let samples = std::slice::from_raw_parts(ptr as *const f32, frames * channels);
        for f in 0..frames {
            let l = samples[f * channels].clamp(-1.0, 1.0);
            let r = if channels >= 2 {
                samples[f * channels + 1].clamp(-1.0, 1.0)
            } else {
                l
            };
            out[f * 2] = (l * 32767.0) as i16;
            out[f * 2 + 1] = (r * 32767.0) as i16;
        }
    } else if !is_float && bits == 16 && channels >= 1 {
        let samples = std::slice::from_raw_parts(ptr as *const i16, frames * channels);
        for f in 0..frames {
            let l = samples[f * channels];
            let r = if channels >= 2 { samples[f * channels + 1] } else { l };
            out[f * 2] = l;
            out[f * 2 + 1] = r;
        }
    } else if bits == 16 && (WAVE_FORMAT_PCM as u16) == 1 {
        let samples = std::slice::from_raw_parts(ptr as *const i16, frames * channels);
        for f in 0..frames {
            out[f * 2] = samples[f * channels];
            out[f * 2 + 1] = samples[f * channels];
        }
    }
    out
}

fn resample_stereo_i16(src: &[i16], src_rate: u32, dst_rate: u32) -> Vec<i16> {
    if src_rate == dst_rate || src_rate == 0 || src.len() < 2 {
        return src.to_vec();
    }
    let src_frames = src.len() / 2;
    let dst_frames = ((src_frames as u64) * (dst_rate as u64) / (src_rate as u64)).max(1) as usize;
    let mut out = vec![0i16; dst_frames * 2];
    for i in 0..dst_frames {
        let pos = (i as f64) * (src_rate as f64) / (dst_rate as f64);
        let idx0 = (pos.floor() as usize).min(src_frames - 1);
        let idx1 = (idx0 + 1).min(src_frames - 1);
        let frac = (pos - idx0 as f64) as f32;
        let l = src[idx0 * 2] as f32 * (1.0 - frac) + src[idx1 * 2] as f32 * frac;
        let r = src[idx0 * 2 + 1] as f32 * (1.0 - frac) + src[idx1 * 2 + 1] as f32 * frac;
        out[i * 2] = l.round().clamp(-32768.0, 32767.0) as i16;
        out[i * 2 + 1] = r.round().clamp(-32768.0, 32767.0) as i16;
    }
    out
}

// ---------------------------------------------------------------------------
// Floating Recording HUD (WDA_EXCLUDEFROMCAPTURE)
// ---------------------------------------------------------------------------

struct RecHudShared {
    stop_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    text: Arc<Mutex<String>>,
}

static REC_HUD: Mutex<Option<RecHudShared>> = Mutex::new(None);

const REC_HUD_W: i32 = 380;
const REC_HUD_H: i32 = 42;
const PAUSE_BTN_X0: i32 = 226;
const PAUSE_BTN_X1: i32 = 296;
const STOP_BTN_X0: i32 = 304;
const STOP_BTN_X1: i32 = 370;

fn spawn_record_hud(
    stop_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    hud_text: Arc<Mutex<String>>,
    region: RectI32,
) -> Option<(isize, thread::JoinHandle<()>)> {
    if let Ok(mut g) = REC_HUD.lock() {
        *g = Some(RecHudShared {
            stop_flag: stop_flag.clone(),
            paused_flag: paused_flag.clone(),
            text: hud_text,
        });
    }
    let (tx, rx) = std::sync::mpsc::channel::<isize>();

    let handle = thread::spawn(move || unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("ScanoutCaptureRecordHud");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(rec_hud_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(800);
        let x = ((region.left + region.right) / 2 - REC_HUD_W / 2)
            .clamp(vx + 16, (vx + vw - REC_HUD_W - 16).max(vx + 16));
        let y = if region.top >= vy + REC_HUD_H + 18 {
            region.top - REC_HUD_H - 10
        } else {
            vy + 14
        };

        let hwnd = match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
            w!("Recording"),
            WS_POPUP | WS_VISIBLE,
            x,
            y,
            REC_HUD_W,
            REC_HUD_H,
            None,
            None,
            hinstance,
            None,
        ) {
            Ok(h) => h,
            Err(_) => {
                let _ = tx.send(0);
                return;
            }
        };

        let round_pref = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round_pref as *const _ as *const _,
            size_of::<u32>() as u32,
        );
        let border_col: u32 = 0x003E3E3E;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border_col as *const _ as *const _,
            size_of::<u32>() as u32,
        );
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        let _ = tx.send(hwnd.0 as isize);

        let mut msg = MSG::default();
        let mut last_paint = Instant::now();
        while !stop_flag.load(Ordering::Relaxed) {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_CLOSE || msg.message == WM_DESTROY {
                    stop_flag.store(true, Ordering::SeqCst);
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if last_paint.elapsed() >= Duration::from_millis(120) {
                let _ = InvalidateRect(hwnd, None, false);
                last_paint = Instant::now();
            }
            thread::sleep(Duration::from_millis(16));
        }
        let _ = DestroyWindow(hwnd);
    });

    match rx.recv_timeout(Duration::from_millis(500)) {
        Ok(raw) if raw != 0 => Some((raw, handle)),
        _ => None,
    }
}

unsafe extern "system" fn rec_hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            if let Ok(guard) = REC_HUD.lock() {
                if let Some(shared) = guard.as_ref() {
                    if x >= PAUSE_BTN_X0 && x <= PAUSE_BTN_X1 {
                        let prev = shared.paused_flag.load(Ordering::Relaxed);
                        shared.paused_flag.store(!prev, Ordering::SeqCst);
                        let _ = InvalidateRect(hwnd, None, false);
                    } else if x >= STOP_BTN_X0 && x <= STOP_BTN_X1 {
                        shared.stop_flag.store(true, Ordering::SeqCst);
                    }
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let rect = ps.rcPaint;

            let bg = CreateSolidBrush(COLORREF(0x002B2B2B));
            FillRect(hdc, &rect, bg);
            let _ = DeleteObject(bg);

            let (text, paused) = REC_HUD
                .lock()
                .ok()
                .and_then(|g| {
                    g.as_ref().map(|s| {
                        (
                            s.text.lock().ok().map(|t| t.clone()).unwrap_or_default(),
                            s.paused_flag.load(Ordering::Relaxed),
                        )
                    })
                })
                .unwrap_or_else(|| (tr("녹화 중...", "Recording...").to_string(), false));

            // Semantic Win11 Fluent REC dot (muted red when recording, muted amber when paused)
            let dot_col = if paused {
                COLORREF(0x00048ACA)
            } else {
                COLORREF(0x003834D1)
            };
            let dot_brush = CreateSolidBrush(dot_col);
            let old_b = SelectObject(hdc, dot_brush);
            let _ = Ellipse(hdc, 14, 15, 25, 26);
            SelectObject(hdc, old_b);
            let _ = DeleteObject(dot_brush);

            // Pause button (neutral control surface with 1px hairline)
            let pause_rc = RECT {
                left: PAUSE_BTN_X0,
                top: 8,
                right: PAUSE_BTN_X1,
                bottom: REC_HUD_H - 8,
            };
            let pb = CreateSolidBrush(COLORREF(0x00343434));
            let pp = CreatePen(PS_SOLID, 1, COLORREF(0x00454545));
            let op = SelectObject(hdc, pp);
            let ob = SelectObject(hdc, pb);
            let _ = RoundRect(hdc, pause_rc.left, pause_rc.top, pause_rc.right, pause_rc.bottom, 5, 5);
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
            let _ = DeleteObject(pb);
            let _ = DeleteObject(pp);

            // Stop button (standard restrained Windows red)
            let stop_rc = RECT {
                left: STOP_BTN_X0,
                top: 8,
                right: STOP_BTN_X1,
                bottom: REC_HUD_H - 8,
            };
            let sb = CreateSolidBrush(COLORREF(0x001C2BC4));
            let sp = CreatePen(PS_SOLID, 1, COLORREF(0x002C3BD4));
            let op2 = SelectObject(hdc, sp);
            let ob2 = SelectObject(hdc, sb);
            let _ = RoundRect(hdc, stop_rc.left, stop_rc.top, stop_rc.right, stop_rc.bottom, 5, 5);
            SelectObject(hdc, ob2);
            SelectObject(hdc, op2);
            let _ = DeleteObject(sb);
            let _ = DeleteObject(sp);

            let font = CreateFontW(
                -12,
                0,
                0,
                0,
                600,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                PCWSTR(w!("Segoe UI").as_ptr()),
            );
            let old_f = SelectObject(hdc, font);
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(0x00F3F3F3));

            let mut label_rc = RECT {
                left: 34,
                top: 0,
                right: PAUSE_BTN_X0 - 6,
                bottom: REC_HUD_H,
            };
            let mut w_label: Vec<u16> = text.encode_utf16().collect();
            DrawTextW(hdc, &mut w_label, &mut label_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

            let mut p_rc = pause_rc;
            let mut w_pause: Vec<u16> = if paused {
                tr("재개", "Resume")
            } else {
                tr("일시정지", "Pause")
            }
            .encode_utf16()
            .collect();
            DrawTextW(hdc, &mut w_pause, &mut p_rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

            let mut s_rc = stop_rc;
            let mut w_stop: Vec<u16> = tr("■ 중지", "■ Stop").encode_utf16().collect();
            DrawTextW(hdc, &mut w_stop, &mut s_rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

            SelectObject(hdc, old_f);
            let _ = DeleteObject(font);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Record the specified desktop `region` as an MP4 (H.264 + optional WASAPI audio) or Animated GIF.
/// If `config.delay_secs > 0`, displays the `WDA_EXCLUDEFROMCAPTURE` countdown HUD right before recording
/// starts; pressing `Esc` during the countdown returns `Ok(None)` without creating any output file.
pub fn run_screen_recording(
    backend: &dyn CaptureBackend,
    region: RectI32,
    config: RecordConfig,
) -> Result<Option<RecordResult>> {
    run_screen_recording_with_countdown(backend, region, config, |secs, r| {
        crate::overlay::run_recording_countdown(secs, Some(r))
    })
}

fn run_screen_recording_with_countdown<F>(
    backend: &dyn CaptureBackend,
    region: RectI32,
    config: RecordConfig,
    countdown_fn: F,
) -> Result<Option<RecordResult>>
where
    F: FnOnce(u32, RectI32) -> bool,
{
    let region = region.normalized();
    let delay = config.effective_delay_secs();
    if delay > 0 && !countdown_fn(delay, region) {
        return Ok(None);
    }

    let ext = match config.format {
        RecordFormat::Mp4 => "mp4",
        RecordFormat::Gif => "gif",
    };
    let out_path = config.output_path.clone().unwrap_or_else(|| {
        let name = default_timestamp_filename(ext).replace("PrismShot_", "PrismShot_Rec_");
        default_save_dir().join(name)
    });

    let stop_flag = Arc::new(AtomicBool::new(false));
    let paused_flag = Arc::new(AtomicBool::new(false));
    let hud_text = Arc::new(Mutex::new(tr("준비 중...", "Preparing...").to_string()));

    let hud_handle = spawn_record_hud(
        stop_flag.clone(),
        paused_flag.clone(),
        hud_text.clone(),
        region,
    );
    thread::sleep(Duration::from_millis(100));

    let res = run_record_loop(
        backend,
        region,
        &config,
        &out_path,
        &stop_flag,
        &paused_flag,
        &hud_text,
    );

    stop_flag.store(true, Ordering::SeqCst);
    if let Some((raw, join)) = hud_handle {
        unsafe {
            let _ = PostMessageW(HWND(raw as *mut _), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        let _ = join.join();
    }

    res.map(Some)
}

fn run_record_loop(
    backend: &dyn CaptureBackend,
    region: RectI32,
    config: &RecordConfig,
    out_path: &Path,
    stop_flag: &Arc<AtomicBool>,
    paused_flag: &Arc<AtomicBool>,
    hud_text: &Arc<Mutex<String>>,
) -> Result<RecordResult> {
    let mut stream = backend.open_region_stream(region)?;
    let mut latest = stream.snapshot_now()?;

    let fps = config.fps.clamp(5, 60);
    let frame_period = Duration::from_secs_f64(1.0 / fps as f64);

    // Clear stale Escape/F9 state
    unsafe {
        let _ = GetAsyncKeyState(VK_ESCAPE.0 as i32);
        let _ = GetAsyncKeyState(VK_F9.0 as i32);
    }

    let pcm_queue: Arc<Mutex<Vec<i16>>> = Arc::new(Mutex::new(Vec::new()));
    let mut audio_thread: Option<thread::JoinHandle<()>> = None;

    let mut mp4_writer: Option<Mp4Writer> = None;
    let mut gif_writer: Option<GifWriter> = None;
    let mut has_audio = false;

    match config.format {
        RecordFormat::Mp4 => {
            let audio_stop = stop_flag.clone();
            let audio_pause = paused_flag.clone();
            if config.capture_audio {
                audio_thread = spawn_wasapi_loopback(audio_stop, audio_pause, pcm_queue.clone());
            }
            let want_audio = audio_thread.is_some();
            let w = Mp4Writer::create(out_path, latest.width, latest.height, fps, want_audio)?;
            has_audio = w.has_audio();
            mp4_writer = Some(w);
        }
        RecordFormat::Gif => {
            gif_writer = Some(GifWriter::create(out_path, latest.width, latest.height, fps)?);
        }
    }

    let tag = match (config.format, has_audio) {
        (RecordFormat::Mp4, true) => tr("MP4+오디오", "MP4+Audio"),
        (RecordFormat::Mp4, false) => "MP4",
        (RecordFormat::Gif, _) => "GIF",
    };

    let mut active_elapsed = Duration::ZERO;
    let mut last_tick = Instant::now();
    let mut next_frame_at = Instant::now();

    while !stop_flag.load(Ordering::Relaxed) {
        unsafe {
            if ((GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16) & 0x8001) != 0
                || ((GetAsyncKeyState(VK_F9.0 as i32) as u16) & 0x8001) != 0
            {
                stop_flag.store(true, Ordering::SeqCst);
                break;
            }
        }

        let now = Instant::now();
        let paused = paused_flag.load(Ordering::Relaxed);
        if !paused {
            active_elapsed += now.saturating_duration_since(last_tick);
        }
        last_tick = now;

        let secs = active_elapsed.as_secs();
        if let Ok(mut t) = hud_text.lock() {
            *t = if paused {
                format!(
                    "{} {:02}:{:02} · {}",
                    tr("일시정지", "Paused"),
                    secs / 60,
                    secs % 60,
                    tag
                )
            } else {
                format!("REC {:02}:{:02} · {} (Esc/F9)", secs / 60, secs % 60, tag)
            };
        }

        if paused {
            thread::sleep(Duration::from_millis(30));
            next_frame_at = Instant::now();
            continue;
        }

        // Pull latest GPU scanout frame if available within remaining slice
        let wait_ms = next_frame_at
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(20) as u32;
        if let Ok(StreamFrame::Frame { image, .. }) = stream.next_frame(wait_ms.max(1)) {
            latest = image;
        }

        if Instant::now() >= next_frame_at {
            let ts_100ns = (active_elapsed.as_nanos() / 100) as i64;
            if let Some(w) = mp4_writer.as_mut() {
                w.write_video_frame(&latest, ts_100ns)?;
                // Drain queued WASAPI audio samples
                if has_audio {
                    let chunk: Vec<i16> = if let Ok(mut q) = pcm_queue.lock() {
                        std::mem::take(&mut *q)
                    } else {
                        Vec::new()
                    };
                    if !chunk.is_empty() {
                        let _ = w.write_audio_pcm(&chunk);
                    }
                }
            } else if let Some(g) = gif_writer.as_mut() {
                g.write_frame(&latest)?;
            }
            next_frame_at += frame_period;
            if next_frame_at + frame_period < Instant::now() {
                next_frame_at = Instant::now() + frame_period;
            }
        }
    }

    stop_flag.store(true, Ordering::SeqCst);
    if let Some(ah) = audio_thread {
        let _ = ah.join();
    }

    let frame_count = if let Some(w) = mp4_writer {
        w.finish()?
    } else if let Some(g) = gif_writer {
        g.finish()
    } else {
        0
    };

    Ok(RecordResult {
        path: out_path.to_path_buf(),
        duration_secs: active_elapsed.as_secs_f32(),
        frame_count,
        has_audio,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_animated_frame(w: u32, h: u32, step: u32) -> CapturedImage {
        let mut img = CapturedImage::new_blank(w, h, 0, 0);
        for y in 0..h {
            for x in 0..w {
                let r = ((x + step * 12) % 256) as u8;
                let g = ((y + step * 8) % 256) as u8;
                let b = ((step * 25) % 256) as u8;
                img.set_pixel(x, y, [r, g, b, 255]);
            }
        }
        img
    }

    #[test]
    fn mp4_encoder_writes_valid_playable_mp4_file() {
        let path = std::env::temp_dir().join("scanout_test_rec.mp4");
        let _ = std::fs::remove_file(&path);
        let mut writer = Mp4Writer::create(&path, 320, 240, 30, false).expect("Mp4Writer init");
        for i in 0..15u32 {
            let f = make_animated_frame(320, 240, i);
            let ts = (i as i64) * (10_000_000 / 30);
            writer.write_video_frame(&f, ts).expect("write frame");
        }
        let frames = writer.finish().expect("finalize mp4");
        assert_eq!(frames, 15);
        let data = std::fs::read(&path).expect("read mp4");
        assert!(data.len() > 1024, "mp4 too small: {}", data.len());
        assert_eq!(&data[4..8], b"ftyp", "missing ISO BMFF ftyp header");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn gif_encoder_writes_valid_animated_gif_file() {
        let path = std::env::temp_dir().join("scanout_test_rec.gif");
        let _ = std::fs::remove_file(&path);
        let mut writer = GifWriter::create(&path, 240, 160, 10).expect("GifWriter init");
        for i in 0..8u32 {
            let f = make_animated_frame(240, 160, i);
            writer.write_frame(&f).expect("write gif frame");
        }
        let frames = writer.finish();
        assert_eq!(frames, 8);
        let data = std::fs::read(&path).expect("read gif");
        assert!(data.len() > 500);
        assert_eq!(&data[0..6], b"GIF89a");
        let _ = std::fs::remove_file(&path);
    }

    struct DummyBackend;
    impl CaptureBackend for DummyBackend {
        fn displays(&self) -> Result<Vec<crate::types::DisplayInfo>> {
            Ok(Vec::new())
        }
        fn capture_display(&self, _display_index: usize) -> Result<CapturedImage> {
            Err(anyhow!("should not be called when countdown cancels"))
        }
        fn capture_virtual_desktop(&self) -> Result<CapturedImage> {
            Err(anyhow!("should not be called when countdown cancels"))
        }
        fn open_region_stream(
            &self,
            _region: RectI32,
        ) -> Result<Box<dyn crate::capture::CaptureStream>> {
            Err(anyhow!("stream must not open when countdown cancels"))
        }
    }

    #[test]
    fn record_config_delay_clamps_and_countdown_cancel_skips_file_creation() {
        let mp4_cfg = RecordConfig::mp4_default().with_delay(5);
        assert_eq!(mp4_cfg.effective_delay_secs(), 5);
        let gif_cfg = RecordConfig::gif_default().with_delay(99);
        assert_eq!(gif_cfg.effective_delay_secs(), 60);

        let cancel_path = std::env::temp_dir().join("prismshot_cancel_delay_test.mp4");
        let _ = std::fs::remove_file(&cancel_path);
        let region = RectI32::new(100, 120, 420, 360);
        let mut seen = None;
        let cfg = RecordConfig {
            output_path: Some(cancel_path.clone()),
            ..RecordConfig::mp4_default().with_delay(3)
        };
        let res = run_screen_recording_with_countdown(&DummyBackend, region, cfg, |secs, r| {
            seen = Some((secs, r));
            false // Simulate pressing Esc during countdown
        })
        .expect("cancel must return Ok(None)");

        assert!(res.is_none());
        assert_eq!(seen, Some((3, region)));
        assert!(!cancel_path.exists(), "cancelled recording must not create file");

        // Zero delay must not invoke countdown callback at all.
        let mut called = false;
        let cfg_zero = RecordConfig {
            output_path: Some(cancel_path),
            ..RecordConfig::gif_default().with_delay(0)
        };
        let err = run_screen_recording_with_countdown(&DummyBackend, region, cfg_zero, |_, _| {
            called = true;
            false
        });
        assert!(!called);
        assert!(err.is_err(), "zero delay should proceed into backend stream");
    }
}
