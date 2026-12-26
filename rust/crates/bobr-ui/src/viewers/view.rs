//! The panel of one value: tabs for text, bytes, tree and image.

use std::io::Read as _;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _,
    button::Button,
    checkbox::Checkbox,
    h_flex,
    input::{Editor, EditorState, Input, InputEvent, InputState},
    list::ListItem,
    tab::{Tab, TabBar},
    tree::{TreeItem, TreeState, tree},
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, FocusHandle, Image, ImageFormat, KeyDownEvent, MouseButton,
    MouseDownEvent, ObjectFit, PathPromptOptions, ScrollStrategy, SharedString, Subscription,
    UniformListScrollHandle, Window, div, img, px, uniform_list,
};

use super::draft::{Draft, Format};
use super::hex::{self, HexEditor, ROW};
use super::markup;
use super::picture::{self, Picture, Refusal};
use crate::i18n::tr;

/// The longest value which is taken from a file, as long as what the value panel reads.
const LONGEST: usize = 15 << 20;

/// The most nodes of the tree.
const TREE_LIMIT: usize = 20_000;

/// Rows moved by Page Up and Page Down.
const PAGE_ROWS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Text,
    Hex,
    Tree,
    Image,
}

const MODES: [(Mode, &str); 4] = [
    (Mode::Text, "viewer.text"),
    (Mode::Hex, "viewer.hex"),
    (Mode::Tree, "viewer.tree"),
    (Mode::Image, "viewer.image"),
];

pub struct ValueViewer {
    pub draft: Draft,
    pub mode: Mode,
    pub editor: Entity<EditorState>,
    /// What the editor was given, to tell a change of the user from a change of line ends.
    shown: SharedString,
    pub formatted: bool,
    pub hex: HexEditor,
    hex_scroll: UniformListScrollHandle,
    hex_focus: FocusHandle,
    search: Entity<InputState>,
    /// The offset to go to in the grid of bytes.
    goto: Entity<InputState>,
    tree: Entity<TreeState>,
    picture: Result<Picture, Refusal>,
    image: Option<Arc<Image>>,
    /// `None` fits the image to the panel.
    pub zoom: Option<f32>,
    /// Quarter turns of the shown image; the value stays as it is.
    pub turns: u8,
    /// Why the last action did nothing.
    pub message: String,
    _subscriptions: [Subscription; 3],
}

fn language(format: Format) -> &'static str {
    match format {
        Format::Json => "json",
        Format::Xml => "html",
        Format::Plain => "text",
    }
}

fn gpui_format(format: image::ImageFormat) -> Option<ImageFormat> {
    match format {
        image::ImageFormat::Png => Some(ImageFormat::Png),
        image::ImageFormat::Jpeg => Some(ImageFormat::Jpeg),
        image::ImageFormat::Gif => Some(ImageFormat::Gif),
        image::ImageFormat::Bmp => Some(ImageFormat::Bmp),
        image::ImageFormat::WebP => Some(ImageFormat::Webp),
        _ => None,
    }
}

/// The image turned by quarters to the right, as PNG.
fn turned(bytes: &[u8], turns: u8) -> Option<Vec<u8>> {
    let image = image::load_from_memory(bytes).ok()?;
    let image = match turns {
        1 => image.rotate90(),
        2 => image.rotate180(),
        _ => image.rotate270(),
    };
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

fn items(nodes: &[markup::Node], path: &str) -> Vec<TreeItem> {
    nodes
        .iter()
        .enumerate()
        .map(|(i, node)| {
            let id = format!("{path}.{i}");
            let children = items(&node.children, &id);
            TreeItem::new(id, node.label.clone())
                .expanded(path.is_empty())
                .children(children)
        })
        .collect()
}

impl ValueViewer {
    pub fn new(draft: Draft, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(language(draft.format))
                .searchable(true)
                .soft_wrap(true)
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(tr("viewer.find")));
        let goto = cx.new(|cx| InputState::new(window, cx).placeholder(tr("viewer.goto")));
        let subscriptions = [
            cx.subscribe(&editor, |this, editor, event, cx| {
                if matches!(event, InputEvent::Change) && !this.formatted {
                    let value = editor.read(cx).value();
                    if value == this.shown {
                        this.draft.revert();
                    } else {
                        this.draft.set(value.as_bytes().to_vec());
                    }
                    cx.notify();
                }
            }),
            cx.subscribe(&search, |this, _, event, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.find(cx);
                }
            }),
            cx.subscribe(&goto, |this, goto, event, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let typed = goto.read(cx).value();
                    this.go_to(&typed, cx);
                }
            }),
        ];
        let mut viewer = Self {
            draft: Draft::new(None, Format::Plain, false),
            mode: Mode::Text,
            editor,
            shown: SharedString::default(),
            formatted: false,
            hex: HexEditor::default(),
            hex_scroll: UniformListScrollHandle::new(),
            hex_focus: cx.focus_handle(),
            search,
            goto,
            tree: cx.new(|cx| TreeState::new(cx)),
            picture: Err(Refusal::NotAnImage),
            image: None,
            zoom: None,
            turns: 0,
            message: String::new(),
            _subscriptions: subscriptions,
        };
        viewer.show(draft, window, cx);
        viewer
    }

    /// Takes another value and picks the tab which suits it.
    pub fn show(&mut self, draft: Draft, window: &mut Window, cx: &mut Context<Self>) {
        self.draft = draft;
        self.formatted = false;
        self.zoom = None;
        self.turns = 0;
        self.editor.update(cx, |editor, cx| {
            editor.set_highlighter(language(self.draft.format), cx);
        });
        self.check_picture();
        let mode = if self.picture.is_ok() {
            Mode::Image
        } else if self.draft.text().is_none() {
            Mode::Hex
        } else {
            Mode::Text
        };
        self.set_mode(mode, window, cx);
    }

    fn check_picture(&mut self) {
        self.picture = picture::check(self.draft.bytes());
        self.image = self
            .picture
            .as_ref()
            .ok()
            .and_then(|p| gpui_format(p.format))
            .map(|format| (format, self.draft.bytes().to_vec()))
            .and_then(|(format, bytes)| match self.turns {
                0 => Some((format, bytes)),
                turns => Some((ImageFormat::Png, turned(&bytes, turns)?)),
            })
            .map(|(format, bytes)| Arc::new(Image::from_bytes(format, bytes)));
    }

    /// Every tab reads the value anew, so that a change made in one is seen in the others.
    pub fn set_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        self.mode = mode;
        self.message.clear();
        match mode {
            Mode::Text => self.load_text(window, cx),
            Mode::Hex => {
                self.hex = HexEditor::new(self.draft.bytes().to_vec());
            }
            Mode::Tree => {
                let nodes = self.indented().map(|text| markup::tree(&text, TREE_LIMIT));
                let items = match nodes {
                    Ok(nodes) => items(&nodes, ""),
                    Err(message) => {
                        self.message = message;
                        Vec::new()
                    }
                };
                self.tree.update(cx, |tree, cx| tree.set_items(items, cx));
            }
            Mode::Image => self.check_picture(),
        }
        cx.notify();
    }

    fn indented(&self) -> Result<String, String> {
        let text = self.draft.text().ok_or_else(|| tr("viewer.not_text"))?;
        match self.draft.format {
            Format::Json => markup::format_json(text),
            Format::Xml => markup::format_xml(text),
            Format::Plain => return Err(tr("viewer.no_structure")),
        }
        .map_err(|problem| problem.message)
    }

    fn load_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut text = self.draft.text().unwrap_or_default().to_owned();
        if self.formatted {
            match self.indented() {
                Ok(indented) => text = indented,
                Err(message) => {
                    self.formatted = false;
                    self.message = message;
                }
            }
        }
        self.editor.update(cx, |editor, cx| {
            editor.set_value(text, window, cx);
        });
        self.shown = self.editor.read(cx).value();
    }

    /// Indented text is for reading: it is never the value.
    pub fn set_formatted(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.formatted = on;
        self.message.clear();
        self.load_text(window, cx);
        cx.notify();
    }

    pub fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.draft.revert();
        self.set_mode(self.mode, window, cx);
    }

    /// Replaces the value with these bytes, as "Load from File" does.
    pub fn replace(&mut self, bytes: Vec<u8>, window: &mut Window, cx: &mut Context<Self>) {
        if bytes.len() > LONGEST {
            self.message = tr("viewer.too_large").to_string();
        } else {
            self.message.clear();
            self.draft.set(bytes);
            self.set_mode(self.mode, window, cx);
        }
        cx.notify();
    }

    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            // one byte more than is taken tells a longer file apart without reading it all
            let read = std::fs::File::open(path).and_then(|file| {
                let mut bytes = Vec::new();
                file.take(LONGEST as u64 + 1).read_to_end(&mut bytes)?;
                Ok(bytes)
            });
            _ = this.update_in(cx, |this, window, cx| match read {
                Ok(bytes) => this.replace(bytes, window, cx),
                Err(error) => {
                    this.message = error.to_string();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Moves the cursor of the bytes to an offset, written in decimal or as `0x1f`.
    pub fn go_to(&mut self, typed: &str, cx: &mut Context<Self>) {
        let typed = typed.trim();
        let offset = match typed
            .strip_prefix("0x")
            .or_else(|| typed.strip_prefix("0X"))
        {
            Some(digits) => usize::from_str_radix(digits, 16),
            None => typed.parse(),
        };
        match offset {
            Ok(offset) if offset < self.hex.bytes.len() => {
                self.message.clear();
                self.hex.go(offset, false);
                self.scroll_to_cursor();
            }
            _ => self.message = tr("viewer.no_offset"),
        }
        cx.notify();
    }

    /// Makes the indented text the value, as "Format" of the JSON and XML editors does.
    pub fn format_value(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.indented() {
            Ok(indented) => self.replace(indented.into_bytes(), window, cx),
            Err(message) => {
                self.message = message;
                cx.notify();
            }
        }
    }

    /// Turns the shown image a quarter to the right.
    pub fn rotate(&mut self, cx: &mut Context<Self>) {
        self.turns = (self.turns + 1) % 4;
        self.check_picture();
        cx.notify();
    }

    /// Writes the value to a file of its own and lets the system open it.
    fn open_in_application(&mut self, cx: &mut Context<Self>) {
        match super::temporary_file(&self.draft) {
            Ok(path) => cx.open_with_system(&path),
            Err(error) => self.message = error.to_string(),
        }
        cx.notify();
    }

    /// Puts the keyboard into the grid of bytes.
    pub fn focus_bytes(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.hex_focus, cx);
    }

    fn find(&mut self, cx: &mut Context<Self>) {
        let needle = hex::needle(&self.search.read(cx).value());
        if self.hex.find(&needle) {
            self.message.clear();
            self.scroll_to_cursor();
        } else {
            self.message = tr("viewer.not_found");
        }
        cx.notify();
    }

    fn scroll_to_cursor(&self) {
        self.hex_scroll
            .scroll_to_item(self.hex.cursor / ROW, ScrollStrategy::Nearest);
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let extend = key.modifiers.shift;
        let cursor = self.hex.cursor;
        let editable = self.draft.editable();
        if key.modifiers.secondary(cx) {
            if key.key == "z" && self.hex.undo() {
                self.draft.set(self.hex.bytes.clone());
            } else {
                return;
            }
        } else {
            match key.key.as_str() {
                "left" => self.hex.go(cursor.saturating_sub(1), extend),
                "right" => self.hex.go(cursor + 1, extend),
                "up" => self.hex.go(cursor.saturating_sub(ROW), extend),
                "down" => self.hex.go(cursor + ROW, extend),
                "pageup" => self.hex.go(cursor.saturating_sub(ROW * PAGE_ROWS), extend),
                "pagedown" => self.hex.go(cursor + ROW * PAGE_ROWS, extend),
                "home" => self.hex.go(cursor - cursor % ROW, extend),
                "end" => self.hex.go(cursor - cursor % ROW + ROW - 1, extend),
                "insert" => self.hex.insert = !self.hex.insert,
                "delete" if editable => self.hex.delete(),
                "backspace" if editable && cursor > 0 => {
                    self.hex.go(cursor - 1, false);
                    self.hex.delete();
                }
                other => {
                    let mut chars = other.chars();
                    let digit = chars.next().and_then(|c| c.to_digit(16));
                    match (digit, chars.next()) {
                        (Some(digit), None) if editable => self.hex.digit(digit as u8),
                        _ => return,
                    }
                }
            }
            if self.hex.bytes != self.draft.bytes() {
                self.draft.set(self.hex.bytes.clone());
            }
        }
        cx.stop_propagation();
        self.scroll_to_cursor();
        cx.notify();
    }

    fn export(&mut self, cx: &mut Context<Self>) {
        let bytes = self.draft.bytes().to_vec();
        let name = match &self.picture {
            Ok(picture) => format!("value.{}", picture.format.extensions_str()[0]),
            Err(_) if self.draft.text().is_some() => "value.txt".to_owned(),
            Err(_) => "value.bin".to_owned(),
        };
        let start = std::env::current_dir().unwrap_or_else(|_| Path::new("/").to_owned());
        let path = cx.prompt_for_new_path(&start, Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            if let Err(error) = std::fs::write(path, bytes) {
                let _ = this.update(cx, |this, cx| {
                    this.message = error.to_string();
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn hex_row(&self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let start = row * ROW;
        let selection = self.hex.selection();
        let cell = |at: usize, text: String, width: f32, cx: &mut Context<Self>| {
            div()
                .id(at)
                .w(px(width))
                .when(selection.contains(&at), |d| d.bg(cx.theme().selection))
                .when(at == self.hex.cursor, |d| {
                    d.border_b_2().border_color(cx.theme().primary)
                })
                .child(text)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        this.hex.go(at, event.modifiers.shift);
                        window.focus(&this.hex_focus, cx);
                        cx.notify();
                    }),
                )
        };
        // one cell more than there are bytes, so that the cursor can stand after the last one
        let end = (start + ROW).min(self.hex.bytes.len() + 1);
        let digits: Vec<_> = (start..end)
            .map(|at| {
                let text = self
                    .hex
                    .bytes
                    .get(at)
                    .map_or_else(|| "··".to_owned(), |b| format!("{b:02X}"));
                cell(at, text, 22., cx)
            })
            .collect();
        let characters: Vec<_> = (start..end.min(self.hex.bytes.len()))
            .map(|at| cell(at, hex::printable(self.hex.bytes[at]).to_string(), 9., cx))
            .collect();
        h_flex()
            .gap_4()
            .child(
                div()
                    .w(px(72.))
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("{start:08X}")),
            )
            .child(h_flex().w(px(16. * 26.)).gap_1().children(digits))
            .child(h_flex().children(characters))
            .into_any_element()
    }

    fn body(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match self.mode {
            Mode::Text if self.draft.text().is_none() => {
                div().p_2().child(tr("viewer.not_text")).into_any_element()
            }
            Mode::Text => Editor::new(&self.editor)
                .h(gpui_kit::relative(1.))
                .readonly(self.formatted || !self.draft.editable())
                .into_any_element(),
            Mode::Hex => {
                let rows = self.hex.bytes.len() / ROW + 1;
                v_flex()
                    .size_full()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(div().flex_1().child(Input::new(&self.search)))
                            .child(div().w(px(110.)).child(Input::new(&self.goto))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .font_family(cx.theme().mono_font_family.clone())
                            .track_focus(&self.hex_focus)
                            .on_key_down(cx.listener(Self::key))
                            .child(
                                uniform_list(
                                    "hex",
                                    rows,
                                    cx.processor(|this, range: Range<usize>, _, cx| {
                                        range.map(|row| this.hex_row(row, cx)).collect::<Vec<_>>()
                                    }),
                                )
                                .track_scroll(&self.hex_scroll)
                                .size_full(),
                            ),
                    )
                    .into_any_element()
            }
            Mode::Tree => tree(&self.tree, |ix, entry, selected, _, _| {
                let sign = if !entry.is_folder() {
                    "  "
                } else if entry.is_expanded() {
                    "▾ "
                } else {
                    "▸ "
                };
                ListItem::new(ix).selected(selected).child(
                    div()
                        .pl(px(16. * entry.depth() as f32))
                        .child(format!("{sign}{}", entry.item().label)),
                )
            })
            .into_any_element(),
            Mode::Image => self.picture_body(window, cx),
        }
    }

    fn picture_body(&self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (picture, image) = match (&self.picture, &self.image) {
            (Ok(picture), Some(image)) => (picture, image),
            (Err(Refusal::TooLarge { width, height }), _) => {
                let text = format!("{} {width} × {height}", tr("viewer.image_large"));
                return div().p_2().child(text).into_any_element();
            }
            (Err(Refusal::Damaged(error)), _) => {
                let text = format!("{} {error}", tr("viewer.image_damaged"));
                return div().p_2().child(text).into_any_element();
            }
            _ => return div().p_2().child(tr("viewer.no_image")).into_any_element(),
        };
        let (mut width, mut height) = (picture.width as f32, picture.height as f32);
        if self.turns % 2 == 1 {
            std::mem::swap(&mut width, &mut height);
        }
        let zoom = |label: &'static str, value: Option<f32>, cx: &mut Context<Self>| {
            Button::new(label)
                .label(label)
                .selected(self.zoom == value)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.zoom = value;
                    cx.notify();
                }))
        };
        let shown = img(image.clone());
        let holder = div().id("picture").flex_1().min_h_0();
        v_flex()
            .size_full()
            .gap_1()
            .child(
                h_flex()
                    .gap_1()
                    .child(format!("{} × {}", picture.width, picture.height))
                    .child(zoom("↔", None, cx))
                    .child(zoom("50%", Some(0.5), cx))
                    .child(zoom("100%", Some(1.), cx))
                    .child(zoom("200%", Some(2.), cx))
                    .child(
                        Button::new("rotate")
                            .label("⟳")
                            .tooltip(tr("viewer.rotate"))
                            .on_click(cx.listener(|this, _, _, cx| this.rotate(cx))),
                    ),
            )
            .child(match self.zoom {
                Some(zoom) => holder
                    .overflow_scroll()
                    .child(shown.w(px(width * zoom)).h(px(height * zoom))),
                // the whole image, never larger than the panel
                None => holder.overflow_hidden().child(
                    shown
                        .w(px(width))
                        .h(px(height))
                        .max_w_full()
                        .max_h_full()
                        .object_fit(ObjectFit::Contain),
                ),
            })
            .into_any_element()
    }
}

impl Render for ValueViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = MODES.iter().position(|(mode, _)| *mode == self.mode);
        let tabs = TabBar::new("modes")
            .selected_index(selected.unwrap_or_default())
            .children(MODES.map(|(_, label)| Tab::new().label(tr(label))))
            .on_click(cx.listener(|this, index: &usize, window, cx| {
                if let Some((mode, _)) = MODES.get(*index) {
                    this.set_mode(*mode, window, cx);
                }
            }));
        let structured = self.draft.format != Format::Plain;
        let status = if !self.message.is_empty() {
            self.message.clone()
        } else if self.draft.is_null() {
            "NULL".to_owned()
        } else if self.draft.truncated {
            tr("viewer.truncated")
        } else if let Some(Err(problem)) = self
            .draft
            .text()
            .filter(|_| self.draft.is_changed())
            .map(|text| self.draft.format.check(text))
        {
            problem.message
        } else if self.mode == Mode::Hex {
            let selection = self.hex.selection();
            format!(
                "{} {} · {} {} · {} {}{}",
                tr("viewer.offset"),
                self.hex.cursor,
                tr("viewer.selected"),
                selection.len(),
                tr("viewer.bytes"),
                self.hex.bytes.len(),
                if self.hex.insert { " · INS" } else { "" },
            )
        } else {
            format!("{} {}", tr("viewer.bytes"), self.draft.bytes().len())
        };
        let body = self.body(window, cx);
        v_flex()
            .size_full()
            .gap_1()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(tabs)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Checkbox::new("formatted")
                            .label(tr("viewer.formatted"))
                            .checked(self.formatted)
                            .disabled(!structured || self.mode != Mode::Text)
                            .on_click(cx.listener(|this, checked, window, cx| {
                                this.set_formatted(*checked, window, cx);
                            })),
                    )
                    .child(
                        Button::new("revert")
                            .label(tr("viewer.revert"))
                            .disabled(!self.draft.is_changed())
                            .on_click(cx.listener(|this, _, window, cx| this.revert(window, cx))),
                    )
                    .child(
                        Button::new("import")
                            .label(tr("viewer.import"))
                            .disabled(!self.draft.editable())
                            .on_click(cx.listener(|this, _, window, cx| this.import(window, cx))),
                    )
                    .child(
                        Button::new("format")
                            .label(tr("viewer.format"))
                            .disabled(!structured || !self.draft.editable() || self.draft.truncated)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.format_value(window, cx);
                            })),
                    )
                    .child(
                        Button::new("open")
                            .label(tr("viewer.open"))
                            .disabled(self.draft.is_null() || self.draft.truncated)
                            .on_click(cx.listener(|this, _, _, cx| this.open_in_application(cx))),
                    )
                    .child(
                        Button::new("export")
                            .label(tr("viewer.export"))
                            .disabled(self.draft.is_null() || self.draft.truncated)
                            .on_click(cx.listener(|this, _, _, cx| this.export(cx))),
                    ),
            )
            .child(div().flex_1().min_h_0().child(body))
            .child(div().text_color(cx.theme().muted_foreground).child(status))
    }
}
