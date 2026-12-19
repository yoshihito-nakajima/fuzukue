//! Placement belongs to the client. The thread, viewer and Files workspace
//! retain ownership of their subscriptions, editors, focus and scroll state.
use super::{
    files_tab::Pane,
    preferences,
    rich_document::Viewer,
    right_area::HANDLE_WIDTH,
    sizes::{touch_button, CONTROL_HEIGHT},
    Client, RightArea,
};
use gpui_kit::{
    base::{ElementExt as _, Selectable as _},
    canvas,
    component::{button::ButtonVariants as _, h_flex, v_flex, ActiveTheme as _},
    div,
    prelude::*,
    px, AnyElement, App, Context, CursorStyle, Entity, FocusHandle, Focusable as _, HitboxBehavior, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, TouchDragEvent, TouchPhase, Window,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[cfg(all(target_os = "macos", any(test, feature = "study-window-check")))]
pub(crate) mod native;

const GRIP: Pixels = px(16.);
const MIN_DOCUMENT: Pixels = px(368.);
const MIN_DOCUMENT_NARROW: Pixels = px(420.);
const MIN_CHAT: Pixels = px(184.);
const INPUT: Pixels = px(76.);
pub(super) const MAX_ROWS: usize = 7;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Layout {
    #[default]
    Original,
    Side,
    Below,
    Only,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
struct Preferences {
    layout: Layout,
    restore: Layout,
    height: f32,
    input_only: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self { layout: Layout::Original, restore: Layout::Below, height: 264., input_only: false }
    }
}

impl Preferences {
    fn load(path: &Path) -> Self {
        let mut prefs: Self = preferences::load(path).unwrap_or_default();
        prefs.height = prefs.height.clamp(f32::from(MIN_CHAT), 4096.);
        if !matches!(prefs.restore, Layout::Side | Layout::Below) {
            prefs.restore = Layout::Below;
        }
        prefs
    }

    fn choose(&mut self, layout: Layout) {
        if matches!(layout, Layout::Side | Layout::Below) {
            self.restore = layout;
        }
        self.layout = layout;
    }

    fn effective(&self, width: Pixels, auxiliary: bool) -> Layout {
        // Keep the choice (and width) for when the window grows again.
        match self.layout {
            Layout::Side if width < px(620.) || auxiliary => Layout::Below,
            layout => layout,
        }
    }
}

// Height is the actual space below the layout controls, including the grip.
// Very short windows can scroll the upper pane. Keep room for the send row.
fn chat_height(height: Pixels, wanted: Pixels, min_document: Pixels) -> Pixels {
    let usable = (height - GRIP).max(px(0.));
    let min = MIN_CHAT.min((usable * 0.5).max(px(116.))).min(usable);
    wanted.clamp(min, (usable - min_document).max(min))
}

struct Drag {
    start: Point<Pixels>,
    height: Pixels,
    preferred: f32,
    touch: bool,
}

pub(super) struct Dock {
    path: PathBuf,
    prefs: Preferences,
    drag: Option<Drag>,
    pub(super) prefer_right: bool,
    pub(super) chat_visible: bool,
    pub(super) full_width: bool,
    pub(super) input_only: bool,
    pub(super) history_focus: FocusHandle,
    return_focus: Option<FocusHandle>,
    stacked: Option<gpui_kit::WeakEntity<Viewer>>,
    height: Pixels,
    min_document: Pixels,
}

impl Dock {
    pub(super) fn new(profile: &Path, cx: &mut App) -> Self {
        let path = profile.join("document-dock.json");
        Self {
            prefs: Preferences::load(&path),
            path,
            drag: None,
            prefer_right: false,
            chat_visible: false,
            full_width: false,
            input_only: false,
            history_focus: cx.focus_handle(),
            return_focus: None,
            stacked: None,
            height: px(0.),
            min_document: MIN_DOCUMENT,
        }
    }

    pub(super) fn document_only(&self) -> bool {
        self.prefs.layout == Layout::Only
    }

    fn save(&self) {
        if let Err(error) = preferences::save(&self.path, &self.prefs) {
            eprintln!("Could not save document layout: {error:#}");
        }
    }

    fn resize(&mut self, y: Pixels) {
        if let Some(drag) = &self.drag {
            let next = chat_height(self.height, drag.height + drag.start.y - y, self.min_document);
            if next == drag.height {
                self.prefs.height = drag.preferred;
            } else if next >= MIN_CHAT {
                self.prefs.height = f32::from(next).round();
            }
        }
    }

    fn finish(&mut self) {
        if self.drag.take().is_some() {
            self.save();
        }
    }

    fn set_stacked(&mut self, viewer: Option<&Entity<Viewer>>, cx: &mut App) {
        let previous = self.stacked.as_ref().and_then(|v| v.upgrade());
        if previous.as_ref() == viewer {
            return;
        }
        if let Some(old) = previous {
            old.update(cx, |v, cx| v.set_chat_below(false, cx));
        }
        if let Some(next) = viewer {
            next.update(cx, |v, cx| v.set_chat_below(true, cx));
        }
        self.stacked = viewer.map(|v| v.downgrade());
    }
}

pub(super) struct Surface {
    pub(super) viewer: Entity<Viewer>,
    pub(super) pane: Option<Pane>,
}

impl Client {
    /// The displayed reader or slide host, never a second viewer of its source.
    /// Re-resolve on use: a temporary preview may cover a still-live Files deck.
    pub(super) fn displayed_document(&self, cx: &App) -> Option<Surface> {
        if self.research.active || self.sidebar_search.visible
            || self.right_area == Some(RightArea::History)
            || (self.reading_active && self.files_panes.active.is_none())
        {
            return None;
        }
        let tab = self.active_tab.and_then(|index| self.tabs.get(index));
        let chat = self.files_panes.active.is_none()
            && tab.is_some_and(|t| Some(&t.opening) == self.selected_opening.as_ref());
        let right = self.right_area == Some(RightArea::Files);
        // A promoted deck stays mounted when a different side panel takes the slot.
        if (right && chat) || (self.dock.prefer_right && (right || self.dock.prefs.layout != Layout::Original)) {
            if let Some(viewer) = self.files_panes.displayed_slides(Pane::Right, cx) {
                return Some(Surface { viewer, pane: Some(Pane::Right) });
            }
        }
        if self.files_panes.active.is_some() {
            let viewer = self.files_panes.displayed_slides(Pane::Main, cx)?;
            return Some(Surface { viewer, pane: Some(Pane::Main) });
        }
        if !tab?.dockable() {
            return None;
        }
        Some(Surface { viewer: self.active_document()?.ok()?, pane: None })
    }

    fn change_layout(&mut self, layout: Layout, window: &mut Window, cx: &mut Context<Self>) {
        let Some(surface) = self.displayed_document(cx) else { return };
        let input = self
            .selected
            .as_ref()
            .and_then(|id| self.drafts.get(id))
            .map(|draft| draft.input.read(cx).focus_handle(cx));
        let hides = layout == Layout::Only
            || (layout == Layout::Original && (self.files_panes.active.is_some() || self.active_document().is_some()));
        if hides
            && (window.has_marked_text(cx)
                || self.selected.as_ref().is_some_and(|id| crate::composing(&self.drafts[id].input, window, cx)))
        {
            return;
        }
        self.dock.finish();
        self.right_pane.finish();
        if hides && self.dock.chat_visible {
            self.dock.return_focus = input
                .into_iter()
                .chain([self.dock.history_focus.clone()])
                .find(|handle| handle.is_focused(window));
            if self.dock.return_focus.is_some() {
                surface.viewer.read(cx).tab_focus(cx).unwrap_or_else(|| self.tab_focus.clone()).focus(window, cx);
            }
        } else if !hides && !self.dock.chat_visible {
            if let Some(handle) = self
                .dock
                .return_focus
                .take()
                .filter(|handle| Some(handle) == input.as_ref() || handle == &self.dock.history_focus)
            {
                handle.focus(window, cx);
            }
        }
        self.dock.prefs.choose(layout);
        self.dock.save();
        cx.notify();
    }

    fn dock_controls(&self, layout: Layout, width: Pixels, cx: &Context<Self>) -> AnyElement {
        let compact = width < px(560.);
        let button = |id: &'static str, key, short| {
            let label = self.locale.text(key);
            touch_button(id)
                .ghost()
                .flex_none()
                .debug_selector(|| id.into())
                .label(if compact { self.locale.text(short) } else { label })
                .tooltip(label)
                .accessibility_label(label)
        };
        let choose = |id, key, short, target| {
            button(id, key, short)
                .selected(layout == target)
                .on_click(cx.listener(move |this, _, window, cx| this.change_layout(target, window, cx)))
        };
        let only = layout == Layout::Only;
        h_flex()
            .id("document-dock-controls")
            .w_full()
            .flex_none()
            .h(CONTROL_HEIGHT)
            .overflow_x_scroll()
            .border_b_1()
            .border_color(cx.theme().border)
            // Keep pointer activation from moving the IME, caret or slide selection.
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .keep_text_selection("document-dock-buttons")
            .when(only, |row| {
                row.child(choose(
                    "document-dock-restore",
                    "document-dock-restore",
                    "document-dock-restore",
                    self.dock.prefs.restore,
                ))
            })
            .child(choose("document-dock-side", "document-dock-side", "document-dock-side-short", Layout::Side))
            .child(choose(
                "document-dock-below",
                "document-dock-below",
                "document-dock-below-short",
                Layout::Below,
            ))
            .when(!only, |row| {
                row.child(choose(
                    "document-dock-only",
                    "document-dock-only",
                    "document-dock-only-short",
                    Layout::Only,
                ))
            })
            .when(layout == Layout::Below, |row| {
                let (key, short) = if self.dock.input_only {
                    ("document-dock-expand", "document-dock-expand-short")
                } else {
                    ("document-dock-collapse", "document-dock-collapse-short")
                };
                row.child(button("document-dock-history", key, short).on_click(cx.listener(
                    |this, _, window, cx| {
                        if this.dock.history_focus.is_focused(window) {
                            if let Some(id) = &this.selected {
                                this.drafts[id].input.read(cx).focus_handle(cx).focus(window, cx);
                            }
                        }
                        this.dock.finish();
                        this.dock.prefs.input_only = !this.dock.prefs.input_only;
                        this.dock.save();
                        cx.notify();
                    },
                )))
            })
            .when(self.dock.prefs.layout != Layout::Original, |row| {
                row.child(choose(
                    "document-dock-original",
                    "document-dock-original",
                    "document-dock-original-short",
                    Layout::Original,
                ))
            })
            .into_any_element()
    }

    fn dock_grip(&self, height: Pixels, cx: &Context<Self>) -> AnyElement {
        let view = cx.weak_entity();
        let capture = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                window.set_cursor_style(CursorStyle::ResizeRow, &hitbox);
                let moving = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase.capture() {
                        let _ = moving.update(cx, |this, cx| {
                            if this.dock.drag.as_ref().is_some_and(|d| !d.touch) {
                                if event.pressed_button == Some(MouseButton::Left) {
                                    this.dock.resize(event.position.y);
                                } else {
                                    this.dock.finish();
                                }
                                cx.notify();
                                cx.stop_propagation();
                            }
                        });
                    }
                });
                let release = view.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() && event.button == MouseButton::Left {
                        let _ = release.update(cx, |this, cx| {
                            if this.dock.drag.as_ref().is_some_and(|d| !d.touch) {
                                this.dock.resize(event.position.y);
                                this.dock.finish();
                                cx.notify();
                                cx.stop_propagation();
                            }
                        });
                    }
                });
                let touch = view.clone();
                window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
                    if !phase.bubble() {
                        return;
                    }
                    let _ = touch.update(cx, |this, cx| {
                        if event.phase == TouchPhase::Started {
                            if window.default_prevented() || !hitbox.is_hovered_at(event.start_position, window) {
                                return;
                            }
                            this.dock.drag = Some(Drag {
                                start: event.start_position,
                                height,
                                preferred: this.dock.prefs.height,
                                touch: true,
                            });
                            window.prevent_default();
                        } else if this
                            .dock
                            .drag
                            .as_ref()
                            .is_some_and(|d| d.touch && d.start == event.start_position)
                        {
                            if event.phase == TouchPhase::Cancelled {
                                this.dock.resize(event.start_position.y);
                            } else {
                                this.dock.resize(event.position.y);
                            }
                            if matches!(event.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                                this.dock.finish();
                            }
                        } else {
                            return;
                        }
                        cx.stop_propagation();
                        cx.notify();
                    });
                });
            },
        )
        .absolute()
        .inset_0();
        let ring = cx.theme().ring;
        div()
            .id("document-dock-divider")
            .debug_selector(|| "document-dock-divider".into())
            .relative()
            .w_full()
            .h(GRIP)
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .group("document-dock-divider")
            .bg(cx.theme().muted)
            .child(
                div()
                    .w(px(48.))
                    .h(px(4.))
                    .rounded_full()
                    .bg(if self.dock.drag.is_some() { ring } else { cx.theme().muted_foreground })
                    .group_hover("document-dock-divider", move |s| s.bg(ring)),
            )
            .child(capture)
            .keep_text_selection("document-dock-grip")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    this.dock.drag = Some(Drag {
                        start: event.position,
                        height,
                        preferred: this.dock.prefs.height,
                        touch: false,
                    });
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .into_any_element()
    }
}

impl Client {
    pub(super) fn render_workspace(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, bool, Option<(Pixels, AnyElement)>) {
        let surface = self
            .displayed_document(cx)
            .filter(|_| self.selected_opening.is_some() && self.selected_opening != self.closing_tab);
        let opted_in = surface.is_some() && self.dock.prefs.layout != Layout::Original;
        let promoted = opted_in
            && self.right_area == Some(RightArea::Files)
            && self.files_panes.displayed_slides(Pane::Right, cx).is_some();
        if opted_in && surface.as_ref().is_some_and(|s| s.pane == Some(Pane::Right)) {
            self.dock.prefer_right = true;
        }
        let right = if promoted { None } else { self.right_area_content(window, cx) };
        let frame = gpui_kit::component::window_paddings(window);
        let panel = right.as_ref().map_or(px(0.), |(width, _)| *width);
        let inset = self.sidebar.inset(window) + frame.left + frame.right + panel;
        let width = window.viewport_size().width - inset;
        let layout = if opted_in { self.dock.prefs.effective(width, right.is_some()) } else { Layout::Original };
        self.dock.chat_visible = matches!(layout, Layout::Side | Layout::Below);
        self.dock.full_width = layout == Layout::Below;
        self.dock.set_stacked(surface.as_ref().filter(|_| layout == Layout::Below).map(|s| &s.viewer), cx);
        self.dock.input_only = self.dock.full_width && self.dock.prefs.input_only;
        let measured = self.dock.height;
        let height =
            if measured > px(0.) { measured } else { window.viewport_size().height - CONTROL_HEIGHT * 2. };
        // A reader above history doesn't need the slide editor's extra
        // thumbnail rail. Leave the other layouts' height limits alone.
        let stacked_reader = self.dock.full_width && !self.dock.input_only
            && surface.as_ref().is_some_and(|s| s.pane.is_none());
        let min_document = if width < px(560.) && !stacked_reader { MIN_DOCUMENT_NARROW } else { MIN_DOCUMENT };
        self.dock.min_document = min_document;
        let chat = chat_height(height, px(self.dock.prefs.height), min_document);
        let input_height = (height - min_document).max(INPUT);
        // Keep part of the transcript visible for a long draft. The same input
        // scrolls internally at the cap, preserving its undo stack and marked text.
        if let Some(draft) = self.selected.as_ref().and_then(|id| self.drafts.get_mut(id)) {
            let rows = if self.dock.full_width {
                let space = if self.dock.input_only {
                    input_height - px(48.)
                } else {
                    chat - CONTROL_HEIGHT * 2. - px(48.)
                };
                let space = space - CONTROL_HEIGHT;
                ((f32::from(space) / 24.) as usize).clamp(1, MAX_ROWS)
            } else {
                MAX_ROWS
            };
            if rows != draft.input_rows {
                draft.input_rows = rows;
                draft.input.update(cx, |input, cx| input.set_auto_grow(1, rows, cx));
            }
        }
        if !self.dock.full_width || self.dock.input_only {
            self.dock.finish();
        }
        let Some(surface) = surface else {
            let (content, protect) = self.main_content(inset, window, cx);
            return (content, protect, right);
        };
        let controls = self.dock_controls(layout, width, cx);
        let root = v_flex().size_full().min_w_0().min_h_0().child(controls);
        let body = div().relative().flex_1().w_full().min_h_0().overflow_hidden();
        if layout == Layout::Original {
            let (content, protect) = self.main_content(inset, window, cx);
            return (root.child(body.child(content)).into_any_element(), protect, right);
        }
        let (side, max_side) = self.right_pane.dimensions(width);
        let document_width = if layout == Layout::Side { side - HANDLE_WIDTH } else { width };
        let inset = window.viewport_size().width - document_width;
        if surface.pane.is_none() && surface.viewer.read(cx).horizontal_inset != inset {
            surface.viewer.update(cx, |viewer, cx| {
                viewer.horizontal_inset = inset;
                cx.notify();
            });
        }
        let work = match surface.pane {
            Some(Pane::Right) => self.files_panes.right().unwrap().clone().into_any_element(),
            Some(Pane::Main) => self.files_panes.main().unwrap().clone().into_any_element(),
            None => v_flex().size_full().min_h_0()
                .child(div().flex_1().min_h_0().w_full().child(surface.viewer.clone()))
                .children(self.document_command(&surface.viewer, cx))
                .into_any_element(),
        };
        let document = div()
            .id("document-dock-work")
            .debug_selector(|| "document-dock-work".into())
            .flex_1()
            .min_h_0()
            .min_w_0()
            .w_full()
            .overflow_y_scroll()
            .child(div().size_full().min_h(min_document).child(work));
        let content = match layout {
            Layout::Only => v_flex().size_full().child(document).into_any_element(),
            Layout::Side => h_flex()
                .size_full()
                .child(div().flex_1().min_w_0().h_full().child(self.conversation(width - side, window, cx)))
                .child(
                    v_flex()
                        .relative()
                        .w(side)
                        .pl(HANDLE_WIDTH)
                        .h_full()
                        .flex_none()
                        .child(document)
                        .child(self.right_pane_divider(side, max_side, cx)),
                )
                .into_any_element(),
            Layout::Below => {
                let view = cx.weak_entity();
                v_flex()
                    .relative()
                    .size_full()
                    .on_prepaint(move |bounds, window, cx| {
                        if bounds.size.height != measured {
                            window.defer(cx, move |_, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    this.dock.height = bounds.size.height;
                                    cx.notify();
                                });
                            });
                        }
                    })
                    .child(document)
                    .when(!self.dock.input_only, |column| column.child(self.dock_grip(chat, cx)))
                    .child(
                        div()
                            .id("document-dock-chat")
                            .debug_selector(|| "document-dock-chat".into())
                            .flex_none()
                            .min_h_0()
                            .w_full()
                            .when(!self.dock.input_only, |area| area.h(chat))
                            .when(self.dock.input_only, |area| {
                                area.max_h(input_height).border_t_1().border_color(cx.theme().border)
                            })
                            .overflow_y_scroll()
                            .child(self.conversation(width, window, cx)),
                    )
                    .into_any_element()
            }
            Layout::Original => unreachable!(),
        };
        (root.child(body.child(content)).into_any_element(), true, right)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_until_opted_in_and_no_forced_stack_on_reload() -> anyhow::Result<()> {
        let profile = tempfile::tempdir()?;
        let path = profile.path().join("document-dock.json");
        let mut prefs = Preferences::load(&path);
        assert_eq!(prefs.effective(px(400.), false), Layout::Original);
        assert!(!path.exists());
        prefs.choose(Layout::Side);
        assert_eq!(prefs.effective(px(420.), false), Layout::Below);
        assert_eq!(prefs.effective(px(1400.), true), Layout::Below);
        assert_eq!(prefs.effective(px(1040.), false), Layout::Side);
        prefs.choose(Layout::Only);
        preferences::save(&path, &prefs)?;
        let only = Preferences::load(&path);
        assert_eq!(only.layout, Layout::Only);
        assert_eq!(only.restore, Layout::Side);
        Ok(())
    }

    #[test]
    fn persisted_height_is_independent_of_collapse_and_transient_clamps() -> anyhow::Result<()> {
        let profile = tempfile::tempdir()?;
        let path = profile.path().join("document-dock.json");
        let prefs = Preferences { height: 331., input_only: true, layout: Layout::Below, ..Default::default() };
        preferences::save(&path, &prefs)?;
        let mut restored = Preferences::load(&path);
        assert_eq!(restored.layout, Layout::Below);
        assert!(restored.input_only);
        restored.input_only = false;
        assert_eq!(chat_height(px(500.), px(restored.height), MIN_DOCUMENT), MIN_CHAT);
        assert_eq!(chat_height(px(800.), px(restored.height), MIN_DOCUMENT), px(331.));
        Ok(())
    }

    #[test]
    fn malformed_preferences_and_old_partial_settings_are_safe() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("prefs.json");
        for corrupt in ["{", r#"{"layout":"unknown"}"#] {
            std::fs::write(&path, corrupt)?;
            assert_eq!(Preferences::load(&path).layout, Layout::Original);
        }
        std::fs::write(&path, r#"{"layout":"only","height":-10,"restore":"only"}"#)?;
        let prefs = Preferences::load(&path);
        assert_eq!(px(prefs.height), MIN_CHAT);
        assert_eq!(prefs.restore, Layout::Below);
        Ok(())
    }

    #[test]
    fn drag_extremes_keep_document_and_input_reachable() {
        assert_eq!(chat_height(px(700.), px(-100.), MIN_DOCUMENT), MIN_CHAT);
        assert_eq!(chat_height(px(700.), px(2000.), MIN_DOCUMENT), px(700.) - GRIP - MIN_DOCUMENT);
        for h in 0..900 {
            let height = px(h as f32);
            let lower = chat_height(height, px(Preferences::default().height), MIN_DOCUMENT);
            assert!(lower >= px(0.) && lower <= height);
            if height >= INPUT + GRIP {
                assert!(lower >= INPUT);
            }
            if height >= MIN_DOCUMENT + GRIP + MIN_CHAT {
                assert!(lower >= MIN_CHAT && height - lower - GRIP >= MIN_DOCUMENT);
            }
        }
    }
}
