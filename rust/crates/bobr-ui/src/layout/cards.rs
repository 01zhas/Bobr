//! The panels of the dock as cards on the window background: rounded, with a shadow and a gap
//! between them, and tabs which are pills. The layout, the drags and the resizing stay with
//! GPUI Kit; the values are those of `docs/bobr/ui-style.md`.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::base::ResizeHandleContext;
use gpui_kit::base::motion::{Transition, transition};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::{
    AnyDrag, BasePanelView, DockArea, DockAreaRenderer, DockContext, DockPlacement, DockSkin,
    DragPanel, DropIndicator, NodeId, PanelHandle, PanelState, TabGroupContext, TabGroupRenderer,
};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, AnyView, App, Axis, ClickEvent, Context, Div,
    ElementId, Entity, FontWeight, Pixels, ScrollHandle, SharedString, Size, Stateful, Window, div,
    px, rems, size,
};

use crate::i18n::tr;
use crate::theme::{self, FONT_SIZE};

/// Half of the gap between two panels.
pub(super) const HALF_GAP: Pixels = px(3.);
/// Keeps the square corners of what a panel shows inside the round corners of its card.
const INSET: Pixels = px(4.);
const STRIP_HEIGHT: f32 = 26.;
const TAB_HEIGHT: f32 = 22.;
const PREVIEW: Size<Pixels> = size(px(96.), px(28.));

/// The skin of GPUI Kit with the look of the groups replaced.
pub(super) struct Cards(Rc<DockSkin>);

impl Cards {
    /// The dock area of the main window, dressed in cards.
    pub(super) fn area(version: usize, window: &mut Window, cx: &mut App) -> Entity<DockArea> {
        let mut skin = None;
        let area = cx.new(|cx| {
            let cards = Self(DockSkin::new(cx));
            skin = Some(cards.0.clone());
            DockArea::new("main", Some(version), window, cx).with_renderer(Rc::new(cards))
        });
        if let Some(skin) = skin {
            // The gap is the divider; its grip still shows under the mouse
            skin.set_split_divider_line_visible(false, cx);
        }
        area
    }
}

impl DockAreaRenderer for Cards {
    fn split_frame(&self, node: NodeId, _: Axis, _: &mut Window, _: &mut App) -> Stateful<Div> {
        // No fill, so that the window shows between the cards
        div().id(("dock-split-frame", node.as_u64()))
    }

    fn render_split_handle(
        &self,
        handle: &ResizeHandleContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.0.render_split_handle(handle, window, cx)
    }

    fn closed_dock_extent(&self, placement: DockPlacement) -> Pixels {
        self.0.closed_dock_extent(placement)
    }

    fn render_dock(
        &self,
        dock: &DockContext,
        content: AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let dock_skin = self.0.render_dock(dock, content, window, cx);
        // Base draws a line on the edge of a dock and offers no way to hide it
        let cover = div().absolute().top_0().left_0().bg(cx.theme().title_bar);
        let cover = match dock.placement() {
            DockPlacement::Left => cover.left_auto().right_0().h_full().w_px(),
            DockPlacement::Bottom => cover.w_full().h_px(),
            _ => cover.h_full().w_px(),
        };
        div()
            .relative()
            .size_full()
            .child(dock_skin)
            .child(cover)
            .into_any_element()
    }

    fn build_placeholder(
        &self,
        state: &PanelState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Arc<dyn BasePanelView>> {
        self.0.build_placeholder(state, window, cx)
    }

    fn tab_group_renderer(&self) -> Rc<dyn TabGroupRenderer> {
        Rc::new(Card {
            inner: self.0.tab_group_renderer(),
            scroll: ScrollHandle::new(),
            shown: Cell::new(None),
        })
    }
}

/// One tab group.
struct Card {
    inner: Rc<dyn TabGroupRenderer>,
    scroll: ScrollHandle,
    /// The tab of the last frame, to scroll to a new one.
    shown: Cell<Option<usize>>,
}

impl TabGroupRenderer for Card {
    fn frame(&self, group: &TabGroupContext, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.inner
            .frame(group, window, cx)
            .bg(cx.theme().transparent)
            .relative()
            .p(HALF_GAP + INSET)
            .pt(HALF_GAP)
            // Behind the tabs and the content, because base clips the frame and its shadow
            .child(
                div()
                    .absolute()
                    .inset(HALF_GAP)
                    .bg(cx.theme().background)
                    .rounded(cx.theme().radius_lg)
                    .shadow(theme::panel_shadow(cx)),
            )
    }

    fn render_tab_bar(
        &self,
        group: &TabGroupContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let visible: Vec<usize> = (0..group.panels().len())
            .filter(|ix| group.panels()[*ix].visible(cx))
            .collect();
        let active = group.active_panel().map(|panel| panel.panel_id(cx));
        let selected = visible
            .iter()
            .position(|ix| Some(group.panels()[*ix].panel_id(cx)) == active);
        if self.shown.replace(selected) != selected
            && let Some(selected) = selected
        {
            self.scroll.scroll_to_item(selected);
        }
        let group = Rc::new(group.clone());
        let tabs: Vec<_> = visible
            .iter()
            .enumerate()
            .map(|(place, ix)| tab(&group, *ix, selected == Some(place), window, cx))
            .collect();
        let handle = group.active_panel().and_then(PanelHandle::of);
        let suffix = handle.and_then(|handle| handle.title_suffix(window, cx));
        let buttons = handle.and_then(|handle| handle.toolbar_buttons(window, cx));
        let overflows = self.scroll.max_offset().x > px(0.);
        h_flex()
            .id("tab-bar")
            .relative()
            .flex_none()
            .w_full()
            .h(rems(STRIP_HEIGHT / FONT_SIZE))
            .gap_1()
            .child(
                h_flex()
                    .id("tabs")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_0p5()
                    .overflow_x_scroll()
                    .track_scroll(&self.scroll)
                    .children(tabs)
                    .child(free_space(&group, visible.len())),
            )
            .when(overflows, |bar| {
                let group = group.clone();
                bar.child(
                    Button::new("more-tabs")
                        .icon(IconName::ChevronDown)
                        .ghost()
                        .xsmall()
                        .tooltip(tr("layout.more_tabs"))
                        .dropdown_menu(move |mut menu, _, _| {
                            for ix in visible.clone() {
                                let to = group.clone();
                                let panel = group.panels()[ix].clone();
                                menu = menu.item(
                                    PopupMenuItem::element(move |window, cx| {
                                        title(&panel, window, cx)
                                    })
                                    .checked(ix == group.active_ix())
                                    .on_click(move |_, window, cx| to.select_tab(ix, window, cx)),
                                );
                            }
                            menu
                        }),
                )
            })
            .children(suffix)
            .children(
                buttons
                    .into_iter()
                    .flatten()
                    .map(|button| button.xsmall().ghost().tab_stop(false)),
            )
            .into_any_element()
    }

    fn render_active_panel(
        &self,
        panel: AnyView,
        group: &TabGroupContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let id = panel.entity_id();
        let motion = cx.theme().motion_tokens();
        let (enter, fast) = (motion.easing_enter.clone(), motion.duration_fast);
        let background = cx.theme().background;
        let content = self.inner.render_active_panel(panel, group, window, cx);
        // The new content shows through a cover which fades away. The content itself is a cached
        // view, which would keep the opacity of its first frame.
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(content)
            .child(div().absolute().inset_0().bg(background).with_animation(
                ElementId::from(("tab-content-enter", id)),
                Animation::new(fast).with_easing(move |progress| enter.sample(progress)),
                |cover, progress| cover.opacity(1. - progress),
            ))
            .into_any_element()
    }

    fn render_drop_indicator(
        &self,
        indicator: DropIndicator,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.inner.render_drop_indicator(indicator, window, cx)
    }
}

fn title(panel: &Arc<dyn BasePanelView>, window: &mut Window, cx: &mut App) -> AnyElement {
    match PanelHandle::of(panel) {
        Some(handle) => handle.title(window, cx),
        None => SharedString::from(panel.panel_name(cx)).into_any_element(),
    }
}

/// The tab which follows the mouse.
struct Preview(Arc<dyn BasePanelView>);

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .w(PREVIEW.width)
            .h(PREVIEW.height)
            .px_2()
            .overflow_hidden()
            .rounded(cx.theme().radius)
            .bg(cx.theme().tab_active)
            .text_color(cx.theme().tab_active_foreground)
            .opacity(0.75)
            .child(title(&self.0, window, cx))
    }
}

fn tab(
    group: &Rc<TabGroupContext>,
    ix: usize,
    selected: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let panel = &group.panels()[ix];
    let id = panel.panel_id(cx);
    let key = SharedString::from(format!("tab-{id:?}"));
    let title = title(panel, window, cx);
    let hovered = window.use_keyed_state(key.clone(), cx, |_, _| false);
    let theme = cx.theme();
    let (tab, text, idle) = (
        theme.tab_active,
        theme.tab_active_foreground,
        theme.tab_foreground,
    );
    let fill = match (selected, *hovered.read(cx)) {
        (true, _) => 1.,
        (false, true) => 0.5,
        (false, false) => 0.,
    };
    let motion = theme.motion_tokens();
    let policy = Transition::new(motion.duration_fast).easing(motion.easing_move.clone());
    let fill = transition(
        ElementId::NamedChild(Arc::new(key.clone().into()), "fill".into()),
        fill,
        policy,
        window,
        cx,
    );
    let theme = cx.theme();
    let (radius, marker) = (theme.radius, theme.drag_border);
    let closable = group.is_panel_closable(id, cx);
    let drag = group.is_draggable().then(|| group.drag_panel(ix, cx));
    let (select, close, middle, dropped) =
        (group.clone(), group.clone(), group.clone(), group.clone());
    let preview = panel.clone();
    h_flex()
        .id(key.clone())
        .debug_selector(move || key.to_string())
        .flex_none()
        .h(rems(TAB_HEIGHT / FONT_SIZE))
        .px_2()
        .gap_1()
        .rounded(radius)
        .bg(tab.opacity(fill))
        .text_color(if selected { text } else { idle })
        .when(selected, |tab| {
            tab.font_weight(FontWeight::SEMIBOLD)
                .shadow(theme::tab_shadow(cx))
        })
        .on_hover(move |over, _, cx| {
            hovered.update(cx, |hovered, cx| {
                *hovered = *over;
                cx.notify();
            })
        })
        .child(title)
        .when(closable, |tab| {
            tab.child(
                Button::new("close")
                    .icon(IconName::Close)
                    .ghost()
                    .xsmall()
                    .tab_stop(false)
                    .accessibility_label(tr("command.close_tab"))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        close.close(id, window, cx);
                    }),
            )
            .on_aux_click(move |event: &ClickEvent, window, cx| {
                if event.is_middle_click() {
                    middle.close(id, window, cx);
                }
            })
        })
        .on_click(move |_, window, cx| select.select_tab(ix, window, cx))
        .when_some(drag.flatten(), |tab, drag| {
            tab.on_drag(drag, move |drag, offset, _, cx| {
                cx.stop_propagation();
                drag.set_drag_offset(offset);
                drag.set_preview_size(PREVIEW);
                cx.new(|_| Preview(preview.clone()))
            })
        })
        .when(group.is_droppable(), |tab| {
            tab.drag_over::<DragPanel>(move |tab, _, _, _| tab.border_l_2().border_color(marker))
                .on_drop(move |drag: &DragPanel, window, cx| {
                    dropped.drop_panel(drag.clone(), Some(ix), true, window, cx)
                })
        })
        .into_any_element()
}

/// The strip after the last tab, which takes a panel dropped past it.
fn free_space(group: &Rc<TabGroupContext>, tabs: usize) -> impl IntoElement + use<> {
    let (panels, items) = (group.clone(), group.clone());
    div()
        .id("free-space")
        .flex_1()
        .h_full()
        .min_w_8()
        .when(group.is_droppable(), |space| {
            space
                .drag_over::<DragPanel>(|space, _, _, cx| space.bg(cx.theme().drop_target))
                .on_drop(move |drag: &DragPanel, window, cx| {
                    // A panel of this group moves to the end, another one is added there
                    let ix = (drag.source() == panels.node()).then(|| tabs - 1);
                    panels.drop_panel(drag.clone(), ix, true, window, cx);
                })
                .on_drop(move |item: &AnyDrag, window, cx| {
                    items.drop_item(item.clone(), None, window, cx)
                })
        })
}
