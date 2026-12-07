use std::{path::Path, sync::Arc, time::Duration};

use crate::gamestream_video::{GameStreamVideo, Output};
use anyhow::{bail, Context, Result};
use gamestream_core::GameStreamDriver;
use remote_audio::playout::Playback;
use remote_core::{
    events::ProtocolEvent, ClientCommand, ConnectOptions, ProtocolDriver, RectPayload,
    SessionEvent, SessionState,
};

/// A view-only diagnostic session using the same paired identity as the viewer.
pub(super) async fn capture(
    host: &str,
    port: u16,
    output: &Path,
    mode: remote_core::options::GameStreamResolution,
) -> Result<()> {
    let dirs = directories::ProjectDirs::from("com", "deskvncviewer", "DeskVNCViewer GPUI")
        .context("No application data directory")?;
    let driver =
        GameStreamDriver::new(Arc::new(crate::gamestream_keys::Keys::new(dirs.data_dir())));
    let (events, mut rx) = tokio::sync::mpsc::channel(32);
    let mut options = ConnectOptions::gamestream(host, port);
    options.protocol = remote_core::options::ProtocolOptions::GameStream(mode);
    let video = GameStreamVideo::new(&mut options, Some(0)).context("Expected GameStream")?;
    options.view_only = true;
    let playback = Playback::start();
    options.gamestream_audio_output = Some(playback.sender.clone());
    let session = driver.spawn("capture".into(), options, events)?;
    let result = tokio::time::timeout(
        Duration::from_secs(150),
        record(&session, &mut rx, &playback, output, video),
    )
    .await;
    session.shutdown();
    result.context("Timed out capturing GameStream desktop")?
}

async fn record(
    session: &remote_core::SessionHandle,
    rx: &mut tokio::sync::mpsc::Receiver<SessionEvent>,
    playback: &Playback,
    output: &Path,
    mut video: GameStreamVideo,
) -> Result<()> {
    let mut codec = "";
    let mut frames = 0u64;
    let mut started: Option<std::time::Instant> = None;
    let mut last_picture = None;
    while let Some(event) = rx.recv().await {
        let decoded = match event {
            SessionEvent::Protocol(ProtocolEvent::GameStreamPairingPin(pin)) => {
                // This is the interactive pairing response on stdout, outside diagnostic logs.
                println!("Sunshine PIN {}", pin.0);
                continue;
            }
            SessionEvent::StateChanged(SessionState::Connecting) => {
                frames = 0;
                started = None;
                last_picture = None;
                video.reset();
                continue;
            }
            SessionEvent::Protocol(ProtocolEvent::GameStreamHevc { size, data }) => {
                match video.hevc(size, data, true).await {
                    Ok(frame) => frame,
                    Err(error) => {
                        if video.disable_hevc() {
                            eprintln!("HEVC failed: {error:#}. Switching to H.264");
                            session
                                .send(ClientCommand::GameStreamFallbackToH264)
                                .await?;
                        }
                        continue;
                    }
                }
            }
            SessionEvent::FramebufferUpdate { rects, .. } => {
                let [update] = rects.as_slice() else {
                    bail!("Expected one GameStream frame")
                };
                let RectPayload::H264 { data, .. } = &update.payload else {
                    bail!("Expected H.264")
                };
                video
                    .avc(data, (update.rect.width, update.rect.height), true)
                    .await?
            }
            SessionEvent::Stats(stats)
                if started.is_some_and(|t| t.elapsed() >= Duration::from_secs(5)) =>
            {
                let frame: crate::frame_image::FrameImage =
                    last_picture.context("Missing decoded picture")?;
                image::save_buffer_with_format(
                    output,
                    &frame.rgba()?,
                    frame.width.into(),
                    frame.height.into(),
                    image::ColorType::Rgba8,
                    image::ImageFormat::Png,
                )?;
                let audio = playback.sample();
                println!("Decoded {frames} {codec} frames, audio packets {}, output frames {}, peak {}, device errors {}", stats.gamestream_audio.map_or(0, |a| a.decoded_packets), audio.rendered_frames, audio.peak, audio.device_errors);
                return Ok(());
            }
            SessionEvent::StateChanged(SessionState::Disconnected { reason, .. }) => {
                bail!("{reason}")
            }
            _ => continue,
        };
        match decoded {
            Output::Picture { frame, backend, .. } => {
                if started.is_none() {
                    println!("Receiving {backend} {}x{}", frame.width, frame.height);
                    started = Some(std::time::Instant::now());
                }
                codec = backend;
                last_picture = Some(frame);
                frames += 1;
            }
            Output::NeedKeyframe => {
                let _ = session.try_send(ClientCommand::Refresh);
            }
            Output::Consumed => {}
        }
    }
    bail!("GameStream session ended")
}
