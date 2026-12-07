use std::time::{Duration, Instant};

use anyhow::{ensure, Result};
use remote_core::ConnectOptions;
use remote_video_render::stream::{Picture, StreamDecoder, StreamFrame};

use crate::frame_image::FrameImage;

#[cfg(windows)]
use crate::windows_video::VideoWorker;
#[cfg(windows)]
type Hevc = VideoWorker;
#[cfg(target_os = "macos")]
type Hevc = remote_video_macos::HevcDecoder;
#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
type Hevc = remote_video_hevc::nvdec::Decoder;
#[cfg(not(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", target_pointer_width = "64")
)))]
type Hevc = ();

pub(super) enum Output {
    Picture {
        frame: FrameImage,
        backend: &'static str,
        copied: usize,
        snapshot: Duration,
    },
    Consumed,
    NeedKeyframe,
}

impl Output {
    fn picture(size: (u16, u16), picture: Picture, backend: &'static str) -> Self {
        let started = Instant::now();
        let copied = match &picture {
            Picture::Rgba(bytes) => bytes.len(),
            #[cfg(target_os = "macos")]
            Picture::Surface(_) => 0,
        };
        Self::Picture {
            frame: FrameImage::from_picture(size.0, size.1, picture),
            backend,
            copied,
            snapshot: started.elapsed(),
        }
    }

    #[cfg(windows)]
    fn texture(frame: FrameImage, backend: &'static str) -> Self {
        Self::Picture {
            frame,
            backend,
            copied: 0,
            snapshot: Duration::ZERO,
        }
    }
}

pub(super) struct GameStreamVideo {
    size: (u16, u16),
    hevc: Option<Hevc>,
    stream: StreamDecoder,
    #[cfg(windows)]
    adapter: Option<u32>,
    #[cfg(windows)]
    avc: Option<VideoWorker>,
}

impl GameStreamVideo {
    pub fn new(options: &mut ConnectOptions, adapter: Option<u32>) -> Option<Self> {
        let mode = options.gamestream_mode()?;
        let hardware =
            std::env::var_os("DESKVNC_GAMESTREAM_DECODER").is_none_or(|v| v != "software");
        let size = mode.dimensions();
        #[cfg(any(
            windows,
            target_os = "macos",
            all(target_os = "linux", target_pointer_width = "64")
        ))]
        let allow_hevc = hardware
            && options.gamestream_quality.codec != remote_core::options::GameStreamCodec::H264;
        #[cfg(not(windows))]
        let _ = adapter;
        #[cfg(windows)]
        let adapter = adapter.filter(|_| hardware);
        #[cfg(windows)]
        let hevc = adapter
            .filter(|_| allow_hevc)
            .and_then(|adapter| VideoWorker::spawn(adapter, Some(size)).ok());
        #[cfg(target_os = "macos")]
        let hevc = (allow_hevc && Hevc::supported()).then(Hevc::default);
        #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
        let hevc = allow_hevc.then(|| Hevc::open(size).ok()).flatten();
        #[cfg(not(any(
            windows,
            target_os = "macos",
            all(target_os = "linux", target_pointer_width = "64")
        )))]
        let hevc = None;
        options.gamestream_hevc = hevc.is_some();
        Some(Self {
            size,
            hevc,
            stream: StreamDecoder::new(hardware),
            #[cfg(windows)]
            adapter,
            #[cfg(windows)]
            avc: None,
        })
    }

    pub fn reset(&mut self) {
        self.stream.await_keyframe();
        #[cfg(windows)]
        {
            self.avc = None;
        }
        #[cfg(target_os = "macos")]
        if self.hevc.is_some() {
            self.hevc = Some(Hevc::default());
        }
    }

    pub fn disable_hevc(&mut self) -> bool {
        self.hevc.take().is_some()
    }

    pub async fn hevc(&mut self, size: (u16, u16), data: Vec<u8>, present: bool) -> Result<Output> {
        ensure!(size == self.size, "Unexpected GameStream HEVC picture size");
        let hw = self
            .hevc
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("HEVC decoder unavailable"))?;
        #[cfg(windows)]
        {
            let frame = hw
                .submit(
                    remote_core::Rect::new(0, 0, size.0, size.1),
                    data,
                    false,
                    present,
                )
                .await?;
            Ok(frame.map_or(Output::Consumed, |f| {
                Output::texture(f, "HEVC · D3D11 DXVA")
            }))
        }
        #[cfg(target_os = "macos")]
        {
            let unit = remote_video_decode::hevc::HevcAnnexB::parse(&data, size)?;
            let frame = hw.decode(&unit)?;
            Ok(if present {
                Output::picture(size, Picture::Surface(frame), "HEVC · VideoToolbox")
            } else {
                Output::Consumed
            })
        }
        #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
        {
            let unit = remote_video_decode::hevc::HevcAnnexB::parse(&data, size)?;
            Ok(hw
                .decode(&unit, present)?
                .map_or(Output::Consumed, |pixels| {
                    Output::picture(size, Picture::Rgba(pixels), "HEVC · NVDEC")
                }))
        }
        #[cfg(not(any(
            windows,
            target_os = "macos",
            all(target_os = "linux", target_pointer_width = "64")
        )))]
        {
            let _ = (hw, data, present);
            anyhow::bail!("HEVC decoder unavailable")
        }
    }

    pub async fn avc(&mut self, data: &[u8], size: (u16, u16), present: bool) -> Result<Output> {
        ensure!(
            size == self.size,
            "Unexpected GameStream H.264 picture size"
        );
        // HEVC and AVC are separate negotiated streams. Release any unused
        // HEVC transform when the host only offers AVC or negotiation retries.
        self.hevc = None;
        #[cfg(windows)]
        if let Some(adapter) = self.adapter {
            if self.avc.is_none() {
                self.avc = VideoWorker::spawn(adapter, None).ok();
            }
            if let Some(worker) = &mut self.avc {
                let rect = remote_core::Rect::new(0, 0, size.0, size.1);
                match worker.submit(rect, data.to_vec(), false, present).await {
                    Ok(Some(frame)) => return Ok(Output::texture(frame, "H.264 · D3D11 DXVA")),
                    Ok(None) => return Ok(Output::Consumed),
                    Err(_) => self.avc = None,
                }
            }
            // Retry this very IDR in software. On a delta the decoder will
            // request a fresh IDR before accepting another dependent picture.
            self.adapter = None;
        }
        let picture = match self.stream.decode_frame(data, size, present) {
            Ok(StreamFrame::Picture(picture)) => picture,
            Ok(StreamFrame::Reference) => return Ok(Output::Consumed),
            Ok(StreamFrame::AwaitingPicture) => return Ok(Output::NeedKeyframe),
            Err(_) => {
                self.stream.await_keyframe();
                return Ok(Output::NeedKeyframe);
            }
        };
        let backend = match &picture {
            Picture::Rgba(_) => "H.264 · OpenH264 CPU",
            #[cfg(target_os = "macos")]
            Picture::Surface(_) => "H.264 · VideoToolbox",
        };
        Ok(Output::picture(size, picture, backend))
    }
}
