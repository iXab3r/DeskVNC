use std::cell::Cell;

use gpui::{
    anchored, deferred, div, point, prelude::*, px, relative, rgb, AnchoredPositionMode,
    AnyElement, Context, Corner, Div, DragMoveEvent, EmptyView, Pixels, Point,
};
use remote_core::ProtocolKind;

use super::{
    app_menu::Command,
    catalog::Menu,
    catalog_view::{menu_item, menu_item_body, menu_panel},
    tabs::{Id, Target},
    toolbar::SESSION_SHORTCUTS,
    Library,
};
use crate::{icons::icon, metrics::GraphPage, viewer::Viewer};

const SIDE: f32 = 34.;
const MARGIN: f32 = 8.;

struct ButtonDrag {
    session: Id,
    offset: Cell<Point<Pixels>>,
}

impl Library {
    pub(super) fn session_button(
        &self,
        viewer: &Viewer,
        id: Id,
        target: Target,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !viewer.presentation.input_ready || !self.preference("showSessionButton", true) {
            return None;
        }
        let pos = viewer.session_button_position;
        let keys = self.catalog.menu == Some(Menu::FloatingKeys(id));
        let immersive = self.catalog.menu == Some(Menu::FloatingImmersive(id));
        let open = self.tabs.active_session_id() == Some(id)
            && (keys
                || immersive
                || self.catalog.menu == Some(Menu::FloatingGraphs(id))
                || self.catalog.menu == Some(Menu::FloatingControls(id)));
        let hint = self.capture_hint(id);
        let palette = self.palette;
        let button = self
            .toolbar_button(
                "session-controls",
                (!open).then_some(hint.unwrap_or("Session controls")),
                open,
            )
            .child(icon(
                "monitor",
                16.,
                if open || hint.is_some() {
                    palette.accent
                } else {
                    palette.secondary
                },
            ))
            .size(px(SIDE))
            .rounded_lg()
            .border_1()
            .border_color(rgb(palette.accent))
            .shadow_md()
            .occlude()
            .on_drag(
                ButtonDrag {
                    session: id,
                    offset: Cell::default(),
                },
                |drag, offset, _, cx| {
                    // GPUI starts the drag on the first move past its threshold.
                    // A fast move can already be outside the button.
                    drag.offset.set(point(
                        offset.x.clamp(px(0.), px(SIDE)),
                        offset.y.clamp(px(0.), px(SIDE)),
                    ));
                    cx.new(|_| EmptyView)
                },
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.focused_pane() != Some(target) {
                    this.focus_pane(target, window, cx);
                }
                if this.tabs.active_session_id() == Some(id) {
                    if matches!(this.catalog.menu, Some(Menu::FloatingKeys(owner) | Menu::FloatingImmersive(owner) | Menu::FloatingGraphs(owner)) if owner == id) {
                        this.catalog.menu = None;
                        cx.notify();
                    } else {
                        this.toggle_menu(Menu::FloatingControls(id), cx);
                    }
                }
            }));
        // The layout box spans the button's travel, so a normalized position
        // stays inside the pane when resizing, maximizing or changing DPI.
        Some(
            div()
                .id(("session-controls-area", id))
                .absolute()
                .left(px(MARGIN))
                .top(px(MARGIN))
                .right(px(MARGIN + SIDE))
                .bottom(px(MARGIN + SIDE))
                .on_drag_move(
                    cx.listener(move |this, event: &DragMoveEvent<ButtonDrag>, _, cx| {
                        let drag = event.drag(cx);
                        if drag.session != id {
                            return;
                        }
                        let pos = event.event.position - event.bounds.origin - drag.offset.get();
                        if let Some(slot) = this.tabs.sessions.get_mut(&id) {
                            slot.viewer.session_button_position = point(
                                (pos.x / event.bounds.size.width.max(px(1.))).clamp(0., 1.),
                                (pos.y / event.bounds.size.height.max(px(1.))).clamp(0., 1.),
                            );
                            this.catalog.menu = None;
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }),
                )
                .child(
                    div()
                        .absolute()
                        .left(relative(pos.x))
                        .top(relative(pos.y))
                        .size(px(SIDE))
                        .on_any_mouse_down(cx.listener(|this, _, _, cx| {
                            this.release_viewer_input(cx);
                            cx.stop_propagation();
                        }))
                        .child(button)
                        .children(open.then(|| {
                            let (corner, x, y) = match (pos.x > 0.5, pos.y > 0.5) {
                                (true, true) => (Corner::BottomRight, -4., SIDE),
                                (true, false) => (Corner::TopRight, -4., 0.),
                                (false, true) => (Corner::BottomLeft, SIDE + 4., SIDE),
                                (false, false) => (Corner::TopLeft, SIDE + 4., 0.),
                            };
                            deferred(
                                anchored()
                                    .position_mode(AnchoredPositionMode::Local)
                                    .position(point(px(x), px(y)))
                                    .anchor(corner)
                                    .snap_to_window()
                                    .child(self.session_button_menu(id, viewer, keys, cx)),
                            )
                            .with_priority(2)
                        })),
                )
                .into_any_element(),
        )
    }

    fn session_button_menu(&self, id: Id, viewer: &Viewer, keys: bool, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let row = |label, symbol, command| {
            let checked =
                self.menu_checked(command) == Some(true) && command != Command::ShowSessionButton;
            menu_item_body(palette, label)
                .child(icon(
                    symbol,
                    14.,
                    if command == Command::Disconnect {
                        palette.danger
                    } else {
                        palette.secondary
                    },
                ))
                .flex()
                .gap_2()
                .child(div().flex_1().child(label))
                .items_center()
                .justify_between()
                .when(checked, |item| {
                    item.child(icon("check", 13., palette.accent))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.tabs.active_session_id() != Some(id) {
                        return;
                    }
                    if command == Command::Disconnect {
                        this.catalog.menu = None;
                        this.request_disconnect(window, cx);
                    } else {
                        this.run_menu(command, window, cx);
                    }
                }))
        };
        let panel = menu_panel(palette)
            .relative()
            .w(px(192.))
            .flex()
            .flex_col()
            .text_size(px(13.))
            .text_color(rgb(palette.primary));
        if self.catalog.menu == Some(Menu::FloatingImmersive(id)) {
            use remote_input::ImmersiveMode::*;
            return panel
                .child(
                    menu_item(palette, "immersive-back", "‹  Session controls").on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_menu(Menu::FloatingControls(id), cx)
                        }),
                    ),
                )
                .children(
                    [
                        ("Off", Off),
                        ("Keyboard", Keyboard),
                        ("Mouse", Mouse),
                        ("Both", Both),
                    ]
                    .into_iter()
                    .map(|(label, mode)| {
                        menu_item(palette, label, label).on_click(cx.listener(
                            move |this, _, window, cx| {
                                if this.tabs.active_session_id() == Some(id) {
                                    this.catalog.menu = None;
                                    this.set_immersive(mode, window, cx);
                                }
                            },
                        ))
                    }),
                )
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(rgb(palette.secondary))
                        .child("Toggle: Ctrl+Shift+I"),
                );
        }
        if self.catalog.menu == Some(Menu::FloatingGraphs(id)) {
            return panel
                .child(
                    menu_item(palette, "graphs-back", "‹  Session controls").on_click(cx.listener(
                        move |this, _, _, cx| this.toggle_menu(Menu::FloatingControls(id), cx),
                    )),
                )
                .children(
                    [GraphPage::Basic, GraphPage::Audio, GraphPage::Advanced]
                        .into_iter()
                        .filter(|page| {
                            *page != GraphPage::Audio || viewer.kind() == ProtocolKind::GameStream
                        })
                        .map(|page| {
                            menu_item_body(palette, page.title())
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(page.title())
                                .when(viewer.graphs.page == Some(page), |el| {
                                    el.child(icon("check", 13., palette.accent))
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.tabs.active_session_id() == Some(id) {
                                        if let Some(viewer) = this.viewer_mut() {
                                            viewer.graphs.page = Some(page);
                                            viewer.show_stats = false;
                                        }
                                        this.catalog.menu = None;
                                        cx.notify();
                                    }
                                }))
                        }),
                );
        }
        if keys {
            return panel
                .child(
                    menu_item(palette, "session-controls-back", "‹  Session controls").on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_menu(Menu::FloatingControls(id), cx)
                        }),
                    ),
                )
                .children(
                    SESSION_SHORTCUTS
                        .iter()
                        .map(|&(label, cmd)| row(label, "keyboard", cmd)),
                );
        }
        panel
            .child(row("Fullscreen", "fullscreen", Command::Fullscreen))
            .child(row("View only", "eye", Command::ViewOnly))
            .when(
                viewer.kind() != ProtocolKind::Ssh && viewer.can_enable_input(),
                |panel| {
                    panel
                        .child(
                            menu_item_body(palette, "immersive-mode")
                                .child(icon("keyboard", 14., palette.secondary))
                                .flex()
                                .gap_2()
                                .items_center()
                                .child(div().flex_1().child("Immersive mode"))
                                .child("›")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_menu(Menu::FloatingImmersive(id), cx)
                                })),
                        )
                        .child(
                            menu_item_body(palette, "session-controls-keys")
                                .child(icon("keyboard", 14., palette.secondary))
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().flex_1().child("Send keys"))
                                .child("›")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_menu(Menu::FloatingKeys(id), cx)
                                })),
                        )
                },
            )
            .when(viewer.kind() != ProtocolKind::Ssh, |panel| {
                panel
                    .when(
                        viewer.kind() != ProtocolKind::Boundary
                            || viewer.presentation.metrics.is_some(),
                        |panel| {
                            panel.child(
                                menu_item_body(palette, "metrics-graphs")
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(icon("activity", 14., palette.secondary))
                                    .child(div().flex_1().child("Metrics graphs"))
                                    .child("›")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_menu(Menu::FloatingGraphs(id), cx);
                                    })),
                            )
                        },
                    )
                    .child(row(
                        "Connection metrics  ·  F9",
                        "activity",
                        Command::Metrics,
                    ))
            })
            .child(row("Hide button", "monitor", Command::ShowSessionButton))
            .child(row("Disconnect", "close", Command::Disconnect).text_color(rgb(palette.danger)))
    }
}
