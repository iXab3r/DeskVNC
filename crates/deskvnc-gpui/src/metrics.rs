use std::time::{Duration, Instant};

use remote_core::SessionStats;

#[derive(Clone, Copy)]
pub struct ConnectionSample {
    pub wire: SessionStats,
    pub work: WorkSample,
    pub playback: Option<remote_audio::playout::PlaybackStats>,
    pub tick: u64,
    pub at: Instant,
}

#[derive(Clone, Copy)]
pub struct WorkSample {
    pub changed_hz: f64,
    pub snapshot_hz: f64,
    pub media_ms: Option<f64>,
    pub compose_ms: Option<f64>,
    pub snapshot_ms: Option<f64>,
    pub snapshot_mib_s: f64,
}

#[derive(Default)]
pub struct WorkMeter {
    updates: u32,
    changed: u32,
    snapshots: u32,
    bytes: u64,
    media: Duration,
    compose: Duration,
    snapshot: Duration,
}

impl WorkMeter {
    pub fn applied(&mut self, changed: bool, wall: Duration, media: Duration) {
        self.updates += 1;
        self.changed += u32::from(changed);
        self.media += media;
        self.compose += wall.saturating_sub(media);
    }

    pub fn snapshot(&mut self, duration: Duration, bytes: usize) {
        self.snapshots += 1;
        self.snapshot += duration;
        self.bytes += bytes as u64;
    }

    pub fn sample(&mut self, elapsed: Duration) -> WorkSample {
        let work = std::mem::take(self);
        let seconds = elapsed.as_secs_f64().max(0.001);
        WorkSample {
            changed_hz: f64::from(work.changed) / seconds,
            snapshot_hz: f64::from(work.snapshots) / seconds,
            media_ms: mean_ms(work.media, work.updates),
            compose_ms: mean_ms(work.compose, work.updates),
            snapshot_ms: mean_ms(work.snapshot, work.snapshots),
            snapshot_mib_s: work.bytes as f64 / (1024. * 1024. * seconds),
        }
    }
}

#[derive(Clone, Copy)]
pub struct PaintSample {
    pub hz: f64,
    pub submit_ms: Option<f64>,
    pub ready_to_paint_ms: Option<f64>,
    pub max_gap_ms: Option<f64>,
}

pub struct PaintMeter {
    sampled_at: Instant,
    last_sequence: Option<Instant>,
    last_paint: Option<Instant>,
    count: u32,
    submit: Duration,
    ready_to_paint: Duration,
    max_gap: Option<Duration>,
}

impl Default for PaintMeter {
    fn default() -> Self {
        Self {
            sampled_at: Instant::now(),
            last_sequence: None,
            last_paint: None,
            count: 0,
            submit: Duration::ZERO,
            ready_to_paint: Duration::ZERO,
            max_gap: None,
        }
    }
}

impl PaintMeter {
    pub fn painted(&mut self, ready: Instant, started: Instant, submit: Duration) {
        if self.last_sequence == Some(ready) {
            return;
        }
        self.last_sequence = Some(ready);
        if let Some(previous) = self.last_paint.replace(started) {
            let gap = started.saturating_duration_since(previous);
            self.max_gap = Some(self.max_gap.map_or(gap, |maximum| maximum.max(gap)));
        }
        self.count += 1;
        self.submit += submit;
        self.ready_to_paint += started.saturating_duration_since(ready);
    }

    pub fn sample(&mut self) -> PaintSample {
        let now = Instant::now();
        let elapsed = now.duration_since(std::mem::replace(&mut self.sampled_at, now));
        let count = std::mem::take(&mut self.count);
        PaintSample {
            hz: f64::from(count) / elapsed.as_secs_f64().max(0.001),
            submit_ms: mean_ms(std::mem::take(&mut self.submit), count),
            ready_to_paint_ms: mean_ms(std::mem::take(&mut self.ready_to_paint), count),
            max_gap_ms: self.max_gap.take().map(|gap| gap.as_secs_f64() * 1000.),
        }
    }
}

fn mean_ms(duration: Duration, count: u32) -> Option<f64> {
    (count != 0).then(|| duration.as_secs_f64() * 1000. / f64::from(count))
}

/// A minute of driver samples per session, including time spent with the panel closed.
pub const GRAPH_SECONDS: f32 = 60.;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GraphPage {
    Basic,
    Audio,
    Advanced,
}

#[derive(Clone, Copy)]
pub struct GraphPoint {
    pub connection: ConnectionSample,
    pub paint: PaintSample,
    /// Rates from consecutive cumulative GameStream counters.
    pub lost_per_second: Option<f64>,
    pub recovered_per_second: Option<f64>,
    pub concealed_per_second: Option<f64>,
    pub underruns_per_second: Option<f64>,
}

pub struct Graphs {
    pub page: Option<GraphPage>,
    pub hidden: std::collections::HashSet<GraphMetric>,
    pub samples: std::rc::Rc<std::collections::VecDeque<GraphPoint>>,
}

impl Default for Graphs {
    fn default() -> Self {
        Self {
            page: None,
            hidden: GraphMetric::ADVANCED
                .iter()
                .copied()
                .filter(|metric| !GraphMetric::BASIC.contains(metric))
                .collect(),
            samples: Default::default(),
        }
    }
}

impl Graphs {
    pub fn clear(&mut self) {
        self.samples = Default::default();
    }

    pub fn push(&mut self, connection: ConnectionSample, paint: PaintSample) {
        let samples = std::rc::Rc::make_mut(&mut self.samples);
        let rate = |counter: fn(&ConnectionSample) -> Option<u64>| {
            let previous = &samples.back()?.connection;
            let seconds = connection
                .at
                .checked_duration_since(previous.at)?
                .as_secs_f64();
            if seconds <= 0. || !connection.follows(previous) {
                return None;
            }
            Some(counter(&connection)?.checked_sub(counter(previous)?)? as f64 / seconds)
        };
        let point = GraphPoint {
            connection,
            paint,
            lost_per_second: rate(|s| Some(s.wire.gamestream_video?.frames_lost)),
            recovered_per_second: rate(|s| Some(s.wire.gamestream_video?.frames_recovered)),
            concealed_per_second: rate(|s| Some(s.wire.gamestream_audio?.concealed_packets)),
            underruns_per_second: rate(|s| Some(s.playout()?.underruns)),
        };
        while samples.len() >= 256
            || samples.front().is_some_and(|p| {
                connection
                    .at
                    .saturating_duration_since(p.connection.at)
                    .as_secs_f32()
                    > GRAPH_SECONDS
            })
        {
            samples.pop_front();
        }
        samples.push_back(point);
    }
}

impl ConnectionSample {
    fn playout(&self) -> Option<remote_audio::playout::PlaybackStats> {
        use remote_audio::playout::OutputState;
        self.playback
            .filter(|p| matches!(p.state, OutputState::Playing | OutputState::Buffering))
    }

    pub fn follows(&self, older: &Self) -> bool {
        older.tick.checked_add(1) == Some(self.tick)
            && self.at.saturating_duration_since(older.at) <= Duration::from_secs(3)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum GraphMetric {
    Receive,
    FrameRate,
    Painted,
    RoundTrip,
    IdleProbe,
    UpdateDelay,
    MediaDecode,
    ReadyToPaint,
    PaintGap,
    Lost,
    Recovered,
    AudioRate,
    AudioQueue,
    AudioReserve,
    AudioConcealed,
    AudioUnderruns,
}

impl GraphMetric {
    pub const BASIC: &[Self] = &[
        Self::Receive,
        Self::FrameRate,
        Self::Painted,
        Self::RoundTrip,
        Self::IdleProbe,
        Self::UpdateDelay,
    ];
    pub const AUDIO: &[Self] = &[
        Self::AudioRate,
        Self::AudioQueue,
        Self::AudioReserve,
        Self::AudioConcealed,
        Self::AudioUnderruns,
    ];
    pub const ADVANCED: &[Self] = &[
        Self::Receive,
        Self::FrameRate,
        Self::Painted,
        Self::RoundTrip,
        Self::IdleProbe,
        Self::UpdateDelay,
        Self::MediaDecode,
        Self::ReadyToPaint,
        Self::PaintGap,
        Self::Lost,
        Self::Recovered,
        Self::AudioRate,
        Self::AudioQueue,
        Self::AudioReserve,
        Self::AudioConcealed,
        Self::AudioUnderruns,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Receive => "Receive bitrate",
            Self::FrameRate => "Received frames / updates",
            Self::Painted => "Painted images",
            Self::RoundTrip => "Network RTT",
            Self::IdleProbe => "Idle probe RTT estimate",
            Self::UpdateDelay => "Request to update estimate",
            Self::MediaDecode => "Client media decode",
            Self::ReadyToPaint => "Snapshot ready to paint",
            Self::PaintGap => "Longest paint gap",
            Self::Lost => "Frames lost",
            Self::Recovered => "Frames recovered by FEC",
            Self::AudioConcealed => "Concealed audio packets",
            Self::AudioUnderruns => "Playback underruns",
            Self::AudioRate => "Opus payload",
            Self::AudioQueue => "Queued audio",
            Self::AudioReserve => "Audio refill target",
        }
    }

    pub fn unit(self) -> &'static str {
        match self {
            Self::Receive => "Mb/s",
            Self::AudioRate => "kb/s",
            Self::FrameRate
            | Self::Painted
            | Self::Lost
            | Self::Recovered
            | Self::AudioConcealed
            | Self::AudioUnderruns => "/s",
            _ => "ms",
        }
    }

    pub fn value(self, p: &GraphPoint) -> Option<f64> {
        use remote_core::RttSource;
        let s = &p.connection;
        let w = &s.wire;
        let value = match self {
            Self::Receive => w.throughput_bps / 1e6,
            Self::FrameRate => f64::from(w.fps),
            Self::Painted => p.paint.hz,
            Self::RoundTrip if w.rtt_source == RttSource::Fence => f64::from(w.rtt_ms),
            Self::IdleProbe if w.rtt_source == RttSource::IdleProbe => f64::from(w.rtt_ms),
            Self::UpdateDelay if w.rtt_source == RttSource::UpdatePipeline => f64::from(w.rtt_ms),
            Self::RoundTrip | Self::IdleProbe | Self::UpdateDelay => return None,
            Self::MediaDecode => s.work.media_ms?,
            Self::ReadyToPaint => p.paint.ready_to_paint_ms?,
            Self::PaintGap => p.paint.max_gap_ms?,
            Self::Lost => p.lost_per_second?,
            Self::Recovered => p.recovered_per_second?,
            Self::AudioRate => f64::from(w.gamestream_audio?.payload_kbps),
            Self::AudioConcealed => p.concealed_per_second?,
            Self::AudioUnderruns => p.underruns_per_second?,
            Self::AudioQueue => s.playout()?.queued_frames as f64 / 48.,
            Self::AudioReserve => s.playout()?.reserve_frames as f64 / 48.,
        };
        (value.is_finite() && value >= 0.).then_some(value)
    }
}
