use std::{collections::VecDeque, rc::Rc};

use gpui::{
    canvas, div, fill, point, prelude::*, px, relative, rgb, rgba, size, AnyElement, Bounds,
    Context, Div, PathBuilder,
};

use super::{tabs::Id, Library};
use crate::{
    icons::icon,
    metrics::{GraphMetric, GraphPage, GraphPoint, GRAPH_SECONDS},
    viewer::Viewer,
};

const INK: u32 = 0xe9ebef;
const MUTED: u32 = 0xc3c6cd;

impl GraphPage {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Basic => "Basic performance",
            Self::Audio => "Audio performance",
            Self::Advanced => "Advanced metrics",
        }
    }
}

impl GraphMetric {
    fn color(self) -> u32 {
        match self {
            Self::Receive => 0xffd340,
            Self::FrameRate => 0x60deac,
            Self::Painted => 0x80bfff,
            Self::RoundTrip => 0xff9750,
            Self::IdleProbe => 0xf6ab73,
            Self::UpdateDelay => 0xff9473,
            Self::MediaDecode => 0x4bd9ee,
            Self::ReadyToPaint => 0xc4a2ff,
            Self::PaintGap => 0xf59ac9,
            Self::Lost => 0xff5d78,
            Self::Recovered => 0xa2df5b,
            Self::AudioRate => 0xf5c54e,
            Self::AudioQueue => 0x61d4c6,
            Self::AudioReserve => 0xabafff,
            Self::AudioConcealed => 0xff9a62,
            Self::AudioUnderruns => 0xfb79ae,
        }
    }
}

// Bitrates share one scale even when their native readings use different prefixes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    Bitrate,
    Rate,
    Time,
}

impl Axis {
    fn of(metric: GraphMetric) -> Self {
        match metric.unit() {
            "Mb/s" | "kb/s" => Self::Bitrate,
            "/s" => Self::Rate,
            _ => Self::Time,
        }
    }

    fn unit(self, page: GraphPage) -> &'static str {
        match self {
            Self::Bitrate if page == GraphPage::Audio => "kb/s",
            Self::Bitrate => "Mb/s",
            Self::Rate => "/s",
            Self::Time => "ms",
        }
    }
}

#[derive(Clone, Copy)]
struct Series {
    metric: GraphMetric,
    // Factor to convert the metric's native units to the displayed axis units.
    factor: f64,
    peak: f64,
    enabled: bool,
}

impl Library {
    pub(super) fn metrics_graphs(
        &self,
        viewer: &Viewer,
        id: Id,
        active: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let page = viewer.graphs.page?;
        if !viewer.presentation.input_ready {
            return None;
        }
        let history = &viewer.graphs.samples;
        let advanced = page == GraphPage::Advanced;
        let candidates = match page {
            GraphPage::Basic => GraphMetric::BASIC,
            GraphPage::Audio => GraphMetric::AUDIO,
            GraphPage::Advanced => GraphMetric::ADVANCED,
        };
        let series: Vec<_> = candidates
            .iter()
            .filter_map(|&metric| {
                let peak = history
                    .iter()
                    .filter_map(|p| metric.value(p))
                    .reduce(f64::max)?;
                let factor = if metric == GraphMetric::AudioRate && page != GraphPage::Audio {
                    0.001
                } else {
                    1.
                };
                Some(Series {
                    metric,
                    factor,
                    peak: peak * factor,
                    enabled: !advanced || !viewer.graphs.hidden.contains(&metric),
                })
            })
            .collect();

        let legend = self.graph_legend(id, advanced, &series, history.back(), cx);
        let enabled: Vec<_> = series.iter().copied().filter(|s| s.enabled).collect();
        let chart = plot(
            history.clone(),
            enabled,
            page,
            if series.is_empty() {
                if history.is_empty() {
                    "Waiting for session statistics"
                } else {
                    "No measurements for this view"
                }
            } else {
                "Select a metric to plot"
            },
        );
        let header = div()
            .flex_shrink_0()
            .h(px(21.))
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(0xb93229))
            .text_color(rgb(0xffffff))
            .text_size(px(11.))
            .child(format!("Performance metrics  ·  {}", page.title()))
            .child(
                div()
                    .id(("close-graphs", id))
                    .absolute()
                    .right_0()
                    .top_0()
                    .h_full()
                    .w(px(25.))
                    .flex()
                    .justify_center()
                    .items_center()
                    .cursor_pointer()
                    .hover(|el| el.bg(rgba(0xffffff28)))
                    .child(icon("close", 13., 0xffffff))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(slot) = this.tabs.sessions.get_mut(&id) {
                            slot.viewer.graphs.page = None;
                        }
                        cx.notify();
                    })),
            );
        let mut body = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .px_3()
            .py_2()
            .gap_2();
        if advanced {
            body = body.child(chart).child(
                div()
                    .id(("graph-key", id))
                    .overflow_y_scroll()
                    .w(relative(0.26))
                    .max_w(px(246.))
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .border_l_1()
                    .border_color(rgba(0xffffff20))
                    .pl_2()
                    .child(legend),
            );
        } else {
            body = body.flex_col().child(chart).child(legend);
        }
        let toolbar = active && !self.preference("hideToolbar", false);
        let panel = div()
            .id(("metrics-graphs", id))
            .occlude()
            .cursor_default()
            .on_any_mouse_down(cx.listener(move |this, _, window, cx| {
                if let Some(target) = this.tabs.target_of(id) {
                    if this.focused_pane() != Some(target) {
                        this.focus_pane(target, window, cx);
                    }
                }
                this.release_viewer_input(cx);
                cx.stop_propagation();
            }))
            .size_full()
            .max_w(px(1120.))
            .max_h(px(540.))
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .rounded_md()
            .bg(rgba(0x17191edb))
            .shadow_md()
            .child(header)
            .child(body);
        Some(
            div()
                .absolute()
                .left_3()
                .right_3()
                .top(px(if toolbar && !viewer.toolbar_bottom {
                    44.
                } else {
                    12.
                }))
                .bottom(px(if toolbar && viewer.toolbar_bottom {
                    48.
                } else {
                    40.
                }))
                .flex()
                .items_center()
                .justify_center()
                .child(panel)
                .into_any_element(),
        )
    }

    fn graph_legend(
        &self,
        id: Id,
        advanced: bool,
        series: &[Series],
        latest: Option<&GraphPoint>,
        cx: &Context<Self>,
    ) -> Div {
        let mut legend = if advanced {
            div().flex().flex_col()
        } else {
            div()
                .flex()
                .flex_wrap()
                .justify_center()
                .items_center()
                .gap_x_4()
                .gap_y_1()
        };
        for s in series {
            let metric = s.metric;
            let value = latest.and_then(|p| metric.value(p)).map_or_else(
                || "—".into(),
                |v| format!("{} {}", reading(v), metric.unit()),
            );
            let color = rgb(metric.color());
            let mut item = div().flex().items_center().gap_1().text_size(px(10.5));
            if advanced {
                item = item.flex_wrap().flex_shrink_0().py(px(3.)).px_1().child(
                    div()
                        .size(px(11.))
                        .flex_shrink_0()
                        .flex()
                        .justify_center()
                        .items_center()
                        .rounded_sm()
                        .bg(rgba(if s.enabled { 0xffffff38 } else { 0xffffff13 }))
                        .when(s.enabled, |el| el.child(icon("check", 10., metric.color()))),
                );
            } else {
                item = item.child(div().size(px(5.)).rounded_full().bg(color));
            }
            item = item.child(
                div()
                    .text_color(if s.enabled { color } else { rgb(MUTED) })
                    .child(metric.label()),
            );
            if s.enabled {
                item = item.child(div().text_color(rgb(INK)).child(value));
            }
            legend = if advanced {
                legend.child(
                    item.id(metric.label())
                        .cursor_pointer()
                        .hover(|el| el.bg(rgba(0xffffff12)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(slot) = this.tabs.sessions.get_mut(&id) {
                                let hidden = &mut slot.viewer.graphs.hidden;
                                if !hidden.remove(&metric) {
                                    hidden.insert(metric);
                                }
                            }
                            cx.notify();
                        })),
                )
            } else {
                legend.child(item)
            };
        }

        legend
    }
}

fn reading(value: f64) -> String {
    if value == 0. || value >= 100. {
        format!("{value:.0}")
    } else if value >= 1. {
        format!("{value:.1}")
    } else if value < 0.01 {
        "<0.01".into()
    } else {
        format!("{value:.2}")
    }
}

fn axis_limit(peak: f64) -> f64 {
    if peak <= 0. {
        return 1.;
    }
    let magnitude = 10_f64.powf(peak.log10().floor());
    let step = [1., 2., 2.5, 5., 10.]
        .into_iter()
        .find(|step| magnitude * step >= peak)
        .unwrap_or(10.);
    (magnitude * step).max(0.01)
}

fn plot(
    history: Rc<VecDeque<GraphPoint>>,
    series: Vec<Series>,
    page: GraphPage,
    empty: &'static str,
) -> Div {
    let mut scales = Vec::new();
    let mut captions = div()
        .flex()
        .justify_between()
        .items_center()
        .h(px(16.))
        .flex_shrink_0();
    for axis in [Axis::Bitrate, Axis::Rate, Axis::Time] {
        let Some(peak) = series
            .iter()
            .filter(|s| Axis::of(s.metric) == axis)
            .map(|s| s.peak)
            .reduce(f64::max)
        else {
            continue;
        };
        let limit = axis_limit(peak);
        scales.push((axis, limit));
        captions = captions.child(format!("{} {}", reading(limit), axis.unit(page)));
    }
    let is_empty = series.is_empty();
    let grid = canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let plot = bounds.inset(px(1.));
            if plot.is_empty() {
                return;
            }
            let w = plot.size.width;
            let h = plot.size.height;
            let columns = ((w / px(25.)).round() as u32 / 4).max(1) * 4;
            let rows = ((h / px(25.)).round() as u32).max(1);
            for col in 0..=columns {
                let x = plot.left() + w * (col as f32 / columns as f32);
                let major = col % (columns / 4) == 0;
                window.paint_quad(fill(
                    Bounds::new(point(x, plot.top()), size(px(0.8), h)),
                    rgba(if major { 0xffffff3c } else { 0xffffff20 }),
                ));
            }
            for row in 0..=rows {
                let y = plot.bottom() - h * (row as f32 / rows as f32);
                window.paint_quad(fill(
                    Bounds::new(point(plot.left(), y), size(w, px(0.8))),
                    rgba(if row == 0 { 0xffffff80 } else { 0xffffff20 }),
                ));
            }
            let Some(latest) = history.back() else {
                return;
            };
            for s in &series {
                let Some((_, limit)) = scales.iter().find(|(axis, _)| *axis == Axis::of(s.metric))
                else {
                    continue;
                };
                let mut path = PathBuilder::stroke(px(if s.metric == GraphMetric::FrameRate {
                    2.2
                } else {
                    1.25
                }));
                let mut previous = None;
                for sample in history.iter() {
                    let Some(v) = s.metric.value(sample) else {
                        previous = None;
                        continue;
                    };
                    let age = latest
                        .connection
                        .at
                        .duration_since(sample.connection.at)
                        .as_secs_f32();
                    let p = point(
                        plot.right() - w * (age / GRAPH_SECONDS).clamp(0., 1.),
                        plot.bottom() - h * (v * s.factor / limit).clamp(0., 1.) as f32,
                    );
                    if previous.is_some_and(|older| sample.connection.follows(older)) {
                        path.line_to(p);
                    } else {
                        path.move_to(p);
                        window.paint_quad(fill(
                            Bounds::new(p, size(px(1.5), px(1.5))),
                            rgb(s.metric.color()),
                        ));
                    }
                    previous = Some(&sample.connection);
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, rgb(s.metric.color()));
                }
            }
        },
    )
    .size_full();
    div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_col()
        .text_size(px(10.))
        .text_color(rgb(MUTED))
        .child(captions)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .bg(rgba(0xffffff05))
                .child(grid)
                .when(is_empty, |el| {
                    el.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(empty),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .justify_between()
                .pt_1()
                .children(["−60 s", "−45", "−30", "−15", "0 s"]),
        )
}
