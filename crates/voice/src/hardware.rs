//! H.264 encoding on the GPU through FFmpeg, tried before OpenH264. Each
//! platform's encoders are tried in turn; the first that opens is used.

use ffmpeg_next::ffi;
use ffmpeg_next::format::Pixel;
use ffmpeg_next::software::scaling;
use ffmpeg_next::{Dictionary, Packet, Rational, codec, encoder, frame, picture};

/// FFmpeg's encoders for each platform, best first.
#[cfg(target_os = "linux")]
const ENCODERS: &[&str] = &["h264_nvenc", "h264_vaapi", "h264_qsv"];
#[cfg(target_os = "macos")]
const ENCODERS: &[&str] = &["h264_videotoolbox"];
#[cfg(target_os = "windows")]
const ENCODERS: &[&str] = &["h264_nvenc", "h264_amf", "h264_qsv", "h264_mf"];
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
const ENCODERS: &[&str] = &[];

/// Options for sending each frame as soon as it's encoded, in the
/// constrained baseline profile every Discord client decodes.
fn options(name: &str) -> Dictionary<'static> {
    let mut options = Dictionary::new();
    let pairs: &[(&str, &str)] = match name {
        "h264_nvenc" => &[
            ("preset", "p4"),
            ("tune", "ll"),
            ("profile", "baseline"),
            ("zerolatency", "1"),
            ("forced-idr", "1"),
        ],
        "h264_vaapi" => &[("profile", "constrained_baseline"), ("async_depth", "1")],
        "h264_qsv" => &[("profile", "baseline"), ("async_depth", "1")],
        "h264_amf" => &[
            ("usage", "ultralowlatency"),
            ("profile", "constrained_baseline"),
        ],
        "h264_videotoolbox" => &[("profile", "baseline"), ("realtime", "1")],
        _ => &[],
    };
    for (key, value) in pairs {
        options.set(key, value);
    }
    options
}

pub struct HardwareEncoder {
    name: &'static str,
    encoder: encoder::Video,
    scaler: scaling::Context,
    rgba: frame::Video,
    /// Staging for VAAPI, which takes frames in GPU memory.
    nv12: frame::Video,
    gpu_frames: Option<GpuFrames>,
    pts: i64,
    keyframe: bool,
}

// SAFETY: every FFmpeg object here is owned by this encoder alone and only
// used through `&mut self`, so moving it to another thread is sound.
unsafe impl Send for HardwareEncoder {}

impl HardwareEncoder {
    /// Opens the first hardware encoder that works at this size, or None.
    pub fn open(width: u32, height: u32, bitrate: u32, fps: u32) -> Option<Self> {
        if let Err(err) = ffmpeg_next::init() {
            tracing::debug!(%err, "FFmpeg failed to initialize");
            return None;
        }
        // Probing prints each missing driver; failures are logged below.
        ffmpeg_next::util::log::set_level(ffmpeg_next::util::log::Level::Quiet);
        ENCODERS.iter().find_map(
            |name| match Self::open_named(name, width, height, bitrate, fps) {
                Ok(encoder) => {
                    tracing::info!(encoder = name, width, height, "hardware video encoder");
                    Some(encoder)
                }
                Err(err) => {
                    tracing::debug!(encoder = name, %err, "hardware encoder unavailable");
                    None
                }
            },
        )
    }

    fn open_named(
        name: &'static str,
        width: u32,
        height: u32,
        bitrate: u32,
        fps: u32,
    ) -> Result<Self, ffmpeg_next::Error> {
        let codec = encoder::find_by_name(name).ok_or(ffmpeg_next::Error::EncoderNotFound)?;
        let mut video = codec::Context::new_with_codec(codec).encoder().video()?;
        let fps = i32::try_from(fps).unwrap_or(30);
        video.set_width(width);
        video.set_height(height);
        video.set_time_base(Rational(1, fps));
        video.set_frame_rate(Some(Rational(fps, 1)));
        video.set_bit_rate(bitrate as usize);
        video.set_max_bit_rate(bitrate as usize);
        video.set_max_b_frames(0);
        video.set_gop(u32::MAX >> 1);
        let gpu_frames = if name == "h264_vaapi" {
            let frames = GpuFrames::vaapi(width, height)?;
            video.set_format(Pixel::VAAPI);
            // SAFETY: the context isn't open yet, and it takes its own
            // reference to the frame pool, released when it's freed.
            unsafe {
                (*video.as_mut_ptr()).hw_frames_ctx = ffi::av_buffer_ref(frames.0);
            }
            Some(frames)
        } else {
            video.set_format(Pixel::NV12);
            None
        };
        let encoder = video.open_with(options(name))?;
        let scaler = scaling::Context::get(
            Pixel::RGBA,
            width,
            height,
            Pixel::NV12,
            width,
            height,
            scaling::Flags::BILINEAR,
        )?;
        Ok(Self {
            name,
            encoder,
            scaler,
            rgba: frame::Video::new(Pixel::RGBA, width, height),
            nv12: frame::Video::new(Pixel::NV12, width, height),
            gpu_frames,
            pts: 0,
            keyframe: true,
        })
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn size(&self) -> (u32, u32) {
        (self.rgba.width(), self.rgba.height())
    }

    pub fn request_keyframe(&mut self) {
        self.keyframe = true;
    }

    /// Encodes RGBA pixels of this encoder's size into Annex B H.264.
    /// Empty while the encoder is still filling its pipeline.
    pub fn encode(&mut self, rgba: &[u8]) -> Result<Vec<u8>, ffmpeg_next::Error> {
        let row = self.rgba.width() as usize * 4;
        let stride = self.rgba.stride(0);
        let data = self.rgba.data_mut(0);
        for (y, line) in rgba.chunks_exact(row).enumerate() {
            data[y * stride..y * stride + row].copy_from_slice(line);
        }
        let mut input = match &self.gpu_frames {
            // Uploading copies, so one staging frame serves every frame.
            Some(frames) => {
                self.scaler.run(&self.rgba, &mut self.nv12)?;
                frames.upload(&self.nv12)?
            }
            // The encoder may hold on to a frame, so each gets its own.
            None => {
                let (width, height) = self.size();
                let mut nv12 = frame::Video::new(Pixel::NV12, width, height);
                self.scaler.run(&self.rgba, &mut nv12)?;
                nv12
            }
        };
        input.set_pts(Some(self.pts));
        self.pts += 1;
        if std::mem::take(&mut self.keyframe) {
            input.set_kind(picture::Type::I);
        }
        self.encoder.send_frame(&input)?;
        let mut out = Vec::new();
        let mut packet = Packet::empty();
        while self.encoder.receive_packet(&mut packet).is_ok() {
            out.extend_from_slice(packet.data().unwrap_or_default());
        }
        Ok(out)
    }
}

/// A pool of frames in GPU memory, for encoders that read from there.
struct GpuFrames(*mut ffi::AVBufferRef);

impl GpuFrames {
    fn vaapi(width: u32, height: u32) -> Result<Self, ffmpeg_next::Error> {
        let (Ok(width), Ok(height)) = (i32::try_from(width), i32::try_from(height)) else {
            return Err(ffmpeg_next::Error::InvalidData);
        };
        // SAFETY: FFmpeg fills `device` on success; the frame pool takes its
        // own reference to it, so ours is released either way. The pool is
        // freed on failure, or owned by the returned value.
        unsafe {
            let mut device = std::ptr::null_mut();
            check(ffi::av_hwdevice_ctx_create(
                &raw mut device,
                ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
                std::ptr::null(),
                std::ptr::null_mut(),
                0,
            ))?;
            let mut pool = ffi::av_hwframe_ctx_alloc(device);
            ffi::av_buffer_unref(&raw mut device);
            if pool.is_null() {
                return Err(ffmpeg_next::Error::Unknown);
            }
            let context = (*pool).data.cast::<ffi::AVHWFramesContext>();
            (*context).format = ffi::AVPixelFormat::AV_PIX_FMT_VAAPI;
            (*context).sw_format = ffi::AVPixelFormat::AV_PIX_FMT_NV12;
            (*context).width = width;
            (*context).height = height;
            (*context).initial_pool_size = 4;
            if let Err(err) = check(ffi::av_hwframe_ctx_init(pool)) {
                ffi::av_buffer_unref(&raw mut pool);
                return Err(err);
            }
            Ok(Self(pool))
        }
    }

    /// Copies a frame into a GPU frame from the pool.
    fn upload(&self, source: &frame::Video) -> Result<frame::Video, ffmpeg_next::Error> {
        let mut gpu = frame::Video::empty();
        // SAFETY: `gpu` is an empty frame the pool fills; `source` matches
        // the pool's software format and size.
        unsafe {
            check(ffi::av_hwframe_get_buffer(self.0, gpu.as_mut_ptr(), 0))?;
            check(ffi::av_hwframe_transfer_data(
                gpu.as_mut_ptr(),
                source.as_ptr(),
                0,
            ))?;
        }
        Ok(gpu)
    }
}

impl Drop for GpuFrames {
    fn drop(&mut self) {
        // SAFETY: we hold one reference, released exactly once here.
        unsafe { ffi::av_buffer_unref(&raw mut self.0) };
    }
}

fn check(code: i32) -> Result<(), ffmpeg_next::Error> {
    if code < 0 {
        Err(ffmpeg_next::Error::from(code))
    } else {
        Ok(())
    }
}
