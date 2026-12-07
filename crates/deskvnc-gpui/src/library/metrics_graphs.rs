use std::{collections::VecDeque, rc::Rc};

use gpui::{
    canvas, div, fill, point, prelude::*, px, rgb, rgba, size, AnyElement, Bounds, Context,
    PathBuilder,
};
use remote_core::ProtocolKind;

use super::{controls::checkbox, onboarding::Palette, tabs::Id, Library};
use crate::{
    icons::icon,
    metrics::{GraphMetric, GraphPage, GraphPoint, GRAPH_SECONDS},
    viewer::Viewer,
};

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
        let palette = self.palette;
        let history = &viewer.graphs.samples;
        let toolbar = active && !self.preference("hideToolbar", false);
        let mut tabs = div().flex().gap_1();
        for (name, choice) in [
            ("Basic", GraphPage::Basic),
            ("Audio", GraphPage::Audio),
            ("Advanced", GraphPage::Advanced),
        ] {
            if choice == GraphPage::Audio && viewer.kind() != ProtocolKind::GameStream {
                continue;
            }
            tabs = tabs.child(
                self.toolbar_button(name, None, page == choice)
                    .child(name)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(slot) = this.tabs.sessions.get_mut(&id) {
                            slot.viewer.graphs.page = Some(choice);
                        }
                        cx.notify();
                    })),
            );
        }

        let mut body = div()
            .id(("graph-series", id))
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2();
        let metrics = match page {
            GraphPage::Basic => GraphMetric::BASIC,
            GraphPage::Audio => GraphMetric::AUDIO,
            GraphPage::Advanced => GraphMetric::ADVANCED,
        };
        let mut visible = 0;
        for &metric in metrics {
            let Some(maximum) = history
                .iter()
                .filter_map(|p| metric.value(p))
                .reduce(f64::max)
            else {
                continue;
            };
            visible += 1;
            let enabled = page != GraphPage::Advanced || !viewer.graphs.hidden.contains(&metric);
            let name = if page == GraphPage::Advanced {
                checkbox(palette, metric.label(), metric.label(), enabled, false)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(slot) = this.tabs.sessions.get_mut(&id) {
                            let hidden = &mut slot.viewer.graphs.hidden;
                            if !hidden.remove(&metric) {
                                hidden.insert(metric);
                            }
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            } else {
                div().child(metric.label()).into_any_element()
            };
            let current = history
                .back()
                .and_then(|p| metric.value(p))
                .map_or_else(|| "—".into(), |v| format!("{v:.1} {}", metric.unit()));
            body = body.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(name)
                            .child(div().text_color(rgb(palette.secondary)).child(current)),
                    )
                    .when(enabled, |row| {
                        row.child(trace(history.clone(), metric, maximum, palette))
                    }),
            );
        }
        if visible == 0 {
            body = body.child(if history.is_empty() {
                "Waiting for session statistics"
            } else {
                "No measurements for this view"
            });
        }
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
            .w_full()
            .max_w(px(400.))
            .max_h_full()
            .min_h_0()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(palette.outline))
            .bg(rgba((palette.inset << 8) | 0xf5))
            .text_color(rgb(palette.primary))
            .text_size(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child("Performance graphs")
                    .child(
                        self.toolbar_button("close-graphs", Some("Close graphs"), false)
                            .child(icon("close", 13., palette.secondary))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(slot) = this.tabs.sessions.get_mut(&id) {
                                    slot.viewer.graphs.page = None;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(tabs)
            .child(body)
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_color(rgb(palette.secondary))
                    .text_size(px(10.))
                    .child("−60 s")
                    .child(div().pr_6().child("Latest sample")),
            );
        Some(
            div()
                .absolute()
                .left_3()
                .right_3()
                .top(px(if toolbar && !viewer.toolbar_bottom {
                    62.
                } else {
                    12.
                }))
                .bottom(px(if toolbar && viewer.toolbar_bottom {
                    62.
                } else {
                    12.
                }))
                .flex()
                .justify_end()
                .items_start()
                .child(panel)
                .into_any_element(),
        )
    }
}

fn trace(
    history: Rc<VecDeque<GraphPoint>>,
    metric: GraphMetric,
    maximum: f64,
    palette: Palette,
) -> impl IntoElement {
    let ceiling = maximum.ceil().max(1.);
    div()
        .relative()
        .h(px(36.))
        .w_full()
        .rounded_sm()
        .bg(rgb(palette.surface))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    let Some(latest) = history.back() else {
                        return;
                    };
                    let plot = bounds.inset(px(2.));
                    if plot.is_empty() {
                        return;
                    }
                    for quarter in 0..=4 {
                        let x = plot.left() + plot.size.width * (quarter as f32 / 4.);
                        window.paint_quad(fill(
                            Bounds::new(point(x, plot.top()), size(px(1.), plot.size.height)),
                            rgb(palette.outline),
                        ));
                    }
                    window.paint_quad(fill(
                        Bounds::new(
                            point(plot.left(), plot.bottom()),
                            size(plot.size.width, px(1.)),
                        ),
                        rgb(palette.outline),
                    ));
                    let mut line = PathBuilder::stroke(px(1.5));
                    let mut previous = None;
                    for sample in history.iter() {
                        let Some(value) = metric.value(sample) else {
                            previous = None;
                            continue;
                        };
                        let age = latest
                            .connection
                            .at
                            .duration_since(sample.connection.at)
                            .as_secs_f32();
                        let p = point(
                            plot.right() - plot.size.width * (age / GRAPH_SECONDS).clamp(0., 1.),
                            plot.bottom() - plot.size.height * (value / ceiling) as f32,
                        );
                        if previous.is_some_and(|older| sample.connection.follows(older)) {
                            line.line_to(p);
                        } else {
                            line.move_to(p);
                            // Isolated measurements and the first sample are visible before a segment exists.
                            window.paint_quad(fill(
                                Bounds::new(p, size(px(2.), px(2.))),
                                rgb(palette.accent),
                            ));
                        }
                        previous = Some(&sample.connection);
                    }
                    if let Ok(path) = line.build() {
                        window.paint_path(path, rgb(palette.accent));
                    }
                },
            )
            .size_full(),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .left_1()
                .text_size(px(9.))
                .text_color(rgb(palette.secondary))
                .child(format!("{ceiling:.0} {}", metric.unit())),
        )
}
