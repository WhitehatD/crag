//! The window: a sidebar of filters, the list they select, and a reader
//! for the memory picked in it.

use std::borrow::Cow;
use std::time::Duration;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Icon, Theme, ThemeMode, TitleBar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::*;

// ---------------------------------------------------------------- icons

/// crag's own icons: Lucide shapes (ISC licence) redrawn at a 1.5 stroke,
/// so every icon in the app has the same weight as the type beside it.
fn own_asset(path: &str) -> Option<&'static [u8]> {
    Some(match path {
        "crag/crab.svg" => include_bytes!("../../../assets/logo-mark.svg"),
        "crag/search.svg" => br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>"#,
        "crag/stack.svg" => br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83Z"/><path d="m22 12.65-9.17 4.16a2 2 0 0 1-1.66 0L2 12.65"/><path d="m22 17.65-9.17 4.16a2 2 0 0 1-1.66 0L2 17.65"/></svg>"#,
        "crag/flag.svg" => br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 8v4"/><path d="M12 16h.01"/></svg>"#,
        "crag/file.svg" => br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/><path d="M8 13h8"/><path d="M8 17h5"/></svg>"#,
        "crag/sun.svg" => br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="4"/><path d="M12 2v2"/><path d="M12 20v2"/><path d="m4.93 4.93 1.41 1.41"/><path d="m17.66 17.66 1.41 1.41"/><path d="M2 12h2"/><path d="M20 12h2"/><path d="m6.34 17.66-1.41 1.41"/><path d="m19.07 4.93-1.41 1.41"/></svg>"#,
        "crag/moon.svg" => br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z"/></svg>"#,
        "crag/x.svg" => br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M17 7 7 17"/><path d="m7 7 10 10"/></svg>"#,
        _ => return None,
    })
}

struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        match own_asset(path) {
            Some(bytes) => Ok(Some(Cow::Borrowed(bytes))),
            None => gpui_kit::assets::AllAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        gpui_kit::assets::AllAssets.list(path)
    }
}

fn icon(name: &'static str, size: f32, color: Hsla) -> Icon {
    Icon::empty().path(name).size(px(size)).text_color(color)
}

// ---------------------------------------------------------------- scale

/// One body size, one for metadata, one for labels, one title. Nothing else.
const BODY_PX: f32 = 13.;
const META_PX: f32 = 12.;
const LABEL_PX: f32 = 11.;
const TITLE_PX: f32 = 20.;
const SIDEBAR_W: f32 = 236.;
const LIST_W: f32 = 400.;

/// What the sidebar has selected: one thing at a time.
#[derive(Clone, PartialEq)]
enum Filter {
    All,
    Attention,
    Files,
    Kind(String),
    Project(String),
}

struct CragApp {
    db: PathBuf,
    focus: FocusHandle,
    input: Entity<InputState>,
    rows: ListState,
    ledger: Ledger,
    loaded: bool,
    error: Option<String>,
    filter: Filter,
    query: Option<(String, Vec<i64>)>,
    typed: usize,
    visible: Vec<usize>,
    selected: Option<i64>,
    open: Option<Detail>,
    dark: bool,
    now: i64,
    _subs: Vec<Subscription>,
}

fn wants_look(n: &Note) -> bool {
    n.summary.count(Fact::Violated) + n.summary.count(Fact::Changed) > 0
}

impl CragApp {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search memories"));
        let subs = vec![
            cx.subscribe_in(&input, window, |this, state, ev: &InputEvent, _, cx| {
                let q = state.read(cx).value().trim().to_string();
                match ev {
                    InputEvent::PressEnter { .. } => this.search(q, Duration::ZERO, cx),
                    InputEvent::Change => this.search(q, Duration::from_millis(160), cx),
                    _ => {}
                }
            }),
        ];
        let dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut this = Self {
            db: ledger_path(),
            focus,
            input,
            rows: ListState::new(0, ListAlignment::Top, px(800.)),
            ledger: Ledger::default(),
            loaded: false,
            error: None,
            filter: Filter::All,
            query: None,
            typed: 0,
            visible: Vec::new(),
            selected: None,
            open: None,
            dark,
            now: now_unix(),
            _subs: subs,
        };
        this.apply_theme(window, cx);
        this.reload(cx);
        this
    }

    fn palette(&self) -> Palette {
        if self.dark {
            Palette::dark()
        } else {
            Palette::light()
        }
    }

    fn apply_theme(&self, window: &mut Window, cx: &mut App) {
        let mode = if self.dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        Theme::change(mode, Some(window), cx);
        let p = self.palette();
        let t = Theme::global_mut(cx);
        t.font_family = BODY.into();
        t.font_size = px(BODY_PX);
        t.foreground = p.text;
        t.caret = p.accent;
        t.selection = p.accent.opacity(0.28);
        t.muted_foreground = p.faint;
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let db = self.db.clone();
        cx.spawn(async move |this, cx| {
            let read = cx.background_spawn(async move { load(&db) }).await;
            this.update(cx, |this, cx| {
                match read {
                    Ok(l) => {
                        this.ledger = l;
                        this.loaded = true;
                    }
                    Err(e) => this.error = Some(format!("{e:#}")),
                }
                this.sync(true, cx);
            })
            .ok();
        })
        .detach();
    }

    fn keeps(&self, n: &Note) -> bool {
        match &self.filter {
            Filter::All => !n.file,
            Filter::Attention => !n.file && wants_look(n),
            Filter::Files => n.file,
            Filter::Kind(k) => !n.file && &n.kind == k,
            Filter::Project(p) => !n.file && &n.project == p,
        }
    }

    /// Recompute the list after any change of filter or search, and select
    /// its first row when asked to or when the selection left the list.
    fn sync(&mut self, reselect: bool, cx: &mut Context<Self>) {
        let l = &self.ledger;
        self.visible = match &self.query {
            Some((_, ids)) => ids
                .iter()
                .filter_map(|id| l.by_id.get(id).copied())
                .filter(|i| self.keeps(&l.notes[*i]))
                .collect(),
            None => (0..l.notes.len())
                .filter(|i| self.keeps(&l.notes[*i]))
                .collect(),
        };
        self.rows.reset(self.visible.len());
        self.now = now_unix();
        let still = self
            .selected
            .is_some_and(|id| self.visible.iter().any(|i| self.ledger.notes[*i].id == id));
        if reselect || !still {
            match self.visible.first().map(|i| self.ledger.notes[*i].id) {
                Some(id) => self.select(id, cx),
                None => {
                    self.selected = None;
                    self.open = None;
                }
            }
        }
        cx.notify();
    }

    fn set_filter(&mut self, f: Filter, cx: &mut Context<Self>) {
        self.filter = f;
        self.sync(true, cx);
    }

    /// Search as the person types, a beat after they stop; Enter asks now.
    fn search(&mut self, q: String, wait: Duration, cx: &mut Context<Self>) {
        self.typed += 1;
        let ticket = self.typed;
        if q.is_empty() {
            if self.query.take().is_some() {
                self.sync(true, cx);
            }
            return;
        }
        let db = self.db.clone();
        cx.spawn(async move |this, cx| {
            if !wait.is_zero() {
                cx.background_executor().timer(wait).await;
            }
            if this
                .read_with(cx, |this, _| this.typed != ticket)
                .unwrap_or(true)
            {
                return;
            }
            let qq = q.clone();
            let read = cx.background_spawn(async move { ask(&db, &qq) }).await;
            this.update(cx, |this, cx| {
                if this.typed != ticket {
                    return;
                }
                match read {
                    Ok(ids) => this.query = Some((q, ids)),
                    Err(e) => this.error = Some(format!("{e:#}")),
                }
                this.sync(true, cx);
            })
            .ok();
        })
        .detach();
    }

    fn select(&mut self, id: i64, cx: &mut Context<Self>) {
        self.selected = Some(id);
        let db = self.db.clone();
        cx.spawn(async move |this, cx| {
            let read = cx.background_spawn(async move { detail(&db, id) }).await;
            this.update(cx, |this, cx| {
                if this.selected != Some(id) {
                    return;
                }
                match read {
                    Ok(d) => this.open = Some(d),
                    Err(e) => this.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.visible.is_empty() {
            return;
        }
        let at = self
            .selected
            .and_then(|id| {
                self.visible
                    .iter()
                    .position(|i| self.ledger.notes[*i].id == id)
            })
            .unwrap_or(0) as isize;
        let next = (at + by).clamp(0, self.visible.len() as isize - 1) as usize;
        self.rows.scroll_to_reveal_item(next);
        let id = self.ledger.notes[self.visible[next]].id;
        self.select(id, cx);
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let typing = self.input.read(cx).focus_handle(cx).is_focused(window);
        match ev.keystroke.key.as_str() {
            "/" if !typing => {
                let handle = self.input.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
                cx.stop_propagation();
            }
            "down" => self.step(1, cx),
            "up" => self.step(-1, cx),
            "j" if !typing => self.step(1, cx),
            "k" if !typing => self.step(-1, cx),
            "escape" => {
                if self.query.is_some() {
                    self.input.update(cx, |s, cx| s.set_value("", window, cx));
                    self.search(String::new(), Duration::ZERO, cx);
                }
                window.focus(&self.focus, cx);
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ sidebar

    #[allow(clippy::too_many_arguments)]
    fn side_item(
        &self,
        id: impl Into<ElementId>,
        lead: AnyElement,
        label: String,
        count: usize,
        target: Filter,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let on = self.filter == target;
        div()
            .id(id)
            .flex_none()
            .h(px(28.))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(6.))
            .cursor_pointer()
            .when(on, |d| d.bg(p.select))
            .when(!on, |d| d.hover(|s| s.bg(p.hover)))
            .on_click(cx.listener(move |this, _, _, cx| this.set_filter(target.clone(), cx)))
            .child(
                div()
                    .flex_none()
                    .w(px(16.))
                    .flex()
                    .justify_center()
                    .child(lead),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(BODY_PX))
                    .text_color(if on { p.text } else { p.text.opacity(0.84) })
                    .when(on, |d| d.font_weight(FontWeight::MEDIUM))
                    .child(label),
            )
            .when(self.loaded, |d| {
                d.child(
                    div()
                        .text_size(px(META_PX))
                        .text_color(p.faint)
                        .child(thousands(count)),
                )
            })
    }

    fn section(&self, title: &'static str, p: &Palette) -> Div {
        div()
            .flex_none()
            .px_2()
            .pt_5()
            .pb_1()
            .text_size(px(LABEL_PX))
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.faint)
            .child(title)
    }

    fn sidebar(&self, p: &Palette, cx: &Context<Self>) -> Div {
        let l = &self.ledger;
        let attention = l.notes.iter().filter(|n| !n.file && wants_look(n)).count();
        let lead = |name: &'static str| icon(name, 15., p.muted).into_any_element();
        let dot = |color: Hsla, square: bool| {
            div()
                .size(px(8.))
                .rounded(px(if square { 2.5 } else { 4. }))
                .bg(color)
                .into_any_element()
        };
        let kinds = l.kinds.iter().take(7).enumerate().map(|(i, (k, n))| {
            let (hue, label) = kind_look(k, p);
            self.side_item(
                ("kind", i),
                dot(hue, false),
                label,
                *n,
                Filter::Kind(k.clone()),
                p,
                cx,
            )
        });
        let projects = l.projects.iter().enumerate().map(|(i, r)| {
            self.side_item(
                ("proj", i),
                dot(p.project(&r.name), true),
                r.name.clone(),
                r.notes,
                Filter::Project(r.name.clone()),
                p,
                cx,
            )
        });
        div()
            .flex_none()
            .w(px(SIDEBAR_W))
            .h_full()
            .flex()
            .flex_col()
            .child(
                div().flex_none().px_3().pt_1().pb_2().child(
                    div()
                        .h(px(30.))
                        .px_2()
                        .rounded(px(7.))
                        .bg(p.field)
                        .border_1()
                        .border_color(p.hairline)
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(icon("crag/search.svg", 14., p.faint))
                        .child(
                            div().flex_1().child(
                                Input::new(&self.input)
                                    .appearance(false)
                                    .text_size(px(BODY_PX)),
                            ),
                        )
                        .child(
                            div()
                                .px_1()
                                .rounded(px(4.))
                                .border_1()
                                .border_color(p.hairline)
                                .text_size(px(LABEL_PX))
                                .text_color(p.faint)
                                .child("/"),
                        ),
                ),
            )
            .child(
                div()
                    .id("side-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_3()
                    .pb_3()
                    .flex()
                    .flex_col()
                    .child(self.side_item(
                        "all",
                        lead("crag/stack.svg"),
                        "All memories".into(),
                        l.memories,
                        Filter::All,
                        p,
                        cx,
                    ))
                    .child(self.side_item(
                        "look",
                        lead("crag/flag.svg"),
                        "Needs a look".into(),
                        attention,
                        Filter::Attention,
                        p,
                        cx,
                    ))
                    .child(self.side_item(
                        "files",
                        lead("crag/file.svg"),
                        "Instruction files".into(),
                        l.files,
                        Filter::Files,
                        p,
                        cx,
                    ))
                    .child(self.section("Types", p))
                    .children(kinds)
                    .child(self.section("Projects", p))
                    .children(projects),
            )
            .child(
                div()
                    .flex_none()
                    .h(px(40.))
                    .px_3()
                    .border_t_1()
                    .border_color(p.hairline)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .px_2()
                            .text_size(px(META_PX))
                            .text_color(p.faint)
                            .child("Read-only"),
                    )
                    .child(
                        div()
                            .id("theme")
                            .size(px(28.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(p.hover))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.dark = !this.dark;
                                this.apply_theme(window, cx);
                                cx.notify();
                            }))
                            .child(icon(
                                if self.dark {
                                    "crag/sun.svg"
                                } else {
                                    "crag/moon.svg"
                                },
                                15.,
                                p.muted,
                            )),
                    ),
            )
    }

    // ------------------------------------------------------------ list

    fn list_title(&self, p: &Palette) -> String {
        if let Some((q, _)) = &self.query {
            return format!("\u{201c}{q}\u{201d}");
        }
        match &self.filter {
            Filter::All => "All memories".into(),
            Filter::Attention => "Needs a look".into(),
            Filter::Files => "Instruction files".into(),
            Filter::Kind(k) => kind_look(k, p).1,
            Filter::Project(name) => name.clone(),
        }
    }

    fn row(&self, ix: usize, cx: &Context<Self>) -> AnyElement {
        let p = self.palette();
        let Some(n) = self.visible.get(ix).and_then(|i| self.ledger.notes.get(*i)) else {
            return div().into_any_element();
        };
        let id = n.id;
        let on = self.selected == Some(id);
        let (hue, label) = kind_look(&n.kind, &p);
        let (title, snippet) = if n.title.is_empty() {
            (n.body.clone(), String::new())
        } else {
            (n.title.clone(), n.body.clone())
        };
        div()
            .w_full()
            .px_2()
            .py(px(1.))
            .child(
                div()
                    .id(("row", id as usize))
                    .w_full()
                    .overflow_hidden()
                    .px_3()
                    .py(px(9.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(p.select))
                    .when(!on, |d| d.hover(|s| s.bg(p.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| this.select(id, cx)))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(BODY_PX))
                                    .line_height(px(18.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.text)
                                    .when(n.file, |d| {
                                        d.font_family(MONO)
                                            .font_weight(FontWeight::NORMAL)
                                            .text_size(px(META_PX))
                                    })
                                    .child(title),
                            )
                            .when(wants_look(n), |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .size(px(6.))
                                        .rounded_full()
                                        .bg(p.fact(Fact::Changed)),
                                )
                            })
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(META_PX))
                                    .text_color(p.faint)
                                    .child(ago(self.now, n.at)),
                            ),
                    )
                    .when(!snippet.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(META_PX))
                                .line_height(px(17.))
                                .text_color(p.muted)
                                .line_clamp(2)
                                .child(snippet),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(LABEL_PX))
                            .text_color(p.faint)
                            .child(div().size(px(6.)).rounded_full().bg(hue))
                            .child(label)
                            .child("·")
                            .child(n.project.clone()),
                    ),
            )
            .into_any_element()
    }

    fn list_pane(&self, p: &Palette, cx: &Context<Self>) -> Div {
        let count = if self.loaded {
            thousands(self.visible.len())
        } else {
            String::new()
        };
        let body: AnyElement = if !self.loaded {
            quiet(
                p,
                if self.error.is_some() {
                    "Could not read the ledger"
                } else {
                    "Reading the ledger…"
                },
                self.error.clone().unwrap_or_default(),
            )
        } else if self.visible.is_empty() {
            match &self.query {
                Some((q, _)) => quiet(
                    p,
                    "Nothing remembered",
                    format!("No memory matches \u{201c}{q}\u{201d}."),
                ),
                None => quiet(p, "Nothing here", String::new()),
            }
        } else {
            list(
                self.rows.clone(),
                cx.processor(|this, ix: usize, _, cx| this.row(ix, cx)),
            )
            .size_full()
            .into_any_element()
        };
        div()
            .flex_none()
            .w(px(LIST_W))
            .h_full()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(p.hairline)
            .bg(p.pane)
            .child(
                div()
                    .flex_none()
                    .h(px(44.))
                    .px_5()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(BODY_PX))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.list_title(p)),
                    )
                    .child(
                        div()
                            .text_size(px(META_PX))
                            .text_color(p.faint)
                            .child(count),
                    )
                    .child(div().flex_1())
                    .when(self.query.is_some(), |d| {
                        d.child(
                            div()
                                .id("clear")
                                .size(px(24.))
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(p.hover))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.input.update(cx, |s, cx| s.set_value("", window, cx));
                                    this.search(String::new(), Duration::ZERO, cx);
                                }))
                                .child(icon("crag/x.svg", 14., p.muted)),
                        )
                    }),
            )
            .child(div().flex_1().min_h_0().child(body))
    }

    // ------------------------------------------------------------ reader

    fn reader(&self, p: &Palette) -> Div {
        let shell = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .border_l_1()
            .border_color(p.hairline)
            .bg(p.reader);
        let Some(d) = &self.open else {
            return shell.child(quiet(
                p,
                if self.loaded {
                    "No memory selected"
                } else {
                    ""
                },
                String::new(),
            ));
        };
        let Some(n) = self.ledger.by_id.get(&d.id).map(|i| &self.ledger.notes[*i]) else {
            return shell;
        };
        let (hue, label) = kind_look(&n.kind, p);
        let meta = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(px(META_PX))
            .text_color(p.muted)
            .child(div().size(px(7.)).rounded_full().bg(hue))
            .child(label)
            .child(div().text_color(p.faint).child("·"))
            .child(n.project.clone())
            .child(div().text_color(p.faint).child("·"))
            .child(when(n.at))
            .child(div().flex_1())
            .child(
                div()
                    .font_family(MONO)
                    .text_size(px(LABEL_PX))
                    .text_color(p.faint)
                    .child(format!("#{}", n.id)),
            );
        let checks = div()
            .mt_8()
            .pt_4()
            .border_t_1()
            .border_color(p.hairline)
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .text_size(px(META_PX))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.muted)
                            .child("Checks"),
                    )
                    .child(div().text_color(p.faint).child(if d.reads.is_empty() {
                        "None. Remembered as written, never read against anything.".to_string()
                    } else {
                        thousands(d.reads.len())
                    })),
            )
            .children(d.reads.iter().map(|r| {
                let flagged = r.fact.asks_for_action();
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when_some(r.statement.clone(), |d, s| {
                        d.child(
                            div()
                                .text_size(px(META_PX))
                                .line_height(px(17.))
                                .text_color(p.faint)
                                .line_clamp(2)
                                .child(format!("\u{201c}{s}\u{201d}")),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(BODY_PX))
                            .line_height(px(19.))
                            .text_color(p.text.opacity(0.9))
                            .child(r.observed.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .text_size(px(LABEL_PX))
                            .text_color(p.faint)
                            .when(flagged, |d| {
                                d.child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.fact(r.fact))
                                        .child(r.fact.as_str()),
                                )
                            })
                            .child(match &r.read_at {
                                Some(at) => format!("read {at}"),
                                None => "never read".into(),
                            }),
                    )
            }));
        shell.child(
            div()
                .id(("reader", d.id as usize))
                .size_full()
                .overflow_y_scroll()
                .child(
                    div()
                        .max_w(px(720.))
                        .px(px(40.))
                        .pt(px(28.))
                        .pb(px(48.))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(meta)
                        .when(!n.file && !n.title.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(TITLE_PX))
                                    .line_height(px(27.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child(n.title.clone()),
                            )
                        })
                        .when_some(n.path.clone().filter(|_| n.file), |el, path| {
                            el.child(div().font_family(MONO).text_size(px(BODY_PX)).child(path))
                        })
                        .when(!n.file && !d.story.trim().is_empty(), |el| {
                            el.child(
                                TextView::markdown(("story", d.id as usize), d.story.clone())
                                    .selectable(true)
                                    .text_size(px(BODY_PX + 0.5))
                                    .line_height(px(21.))
                                    .text_color(p.text.opacity(0.88)),
                            )
                        })
                        .child(checks),
                ),
        )
    }
}

fn quiet(p: &Palette, title: &str, body: String) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1()
        .child(
            div()
                .text_size(px(BODY_PX))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.muted)
                .child(title.to_string()),
        )
        .when(!body.is_empty(), |d| {
            d.child(
                div()
                    .max_w(px(300.))
                    .text_size(px(META_PX))
                    .text_color(p.faint)
                    .text_center()
                    .child(body),
            )
        })
        .into_any_element()
}

impl Render for CragApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        div()
            .id("root")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .flex()
            .flex_col()
            .font_family(BODY)
            .text_size(px(BODY_PX))
            .text_color(p.text)
            .bg(p.tint)
            .child(
                TitleBar::new()
                    .bg(transparent_black())
                    .border_color(transparent_black())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .child(
                                svg()
                                    .path("crag/crab.svg")
                                    .w(px(16.))
                                    .h(px(12.5))
                                    .text_color(p.accent),
                            )
                            .child(
                                div()
                                    .text_size(px(BODY_PX))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child("crag"),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.sidebar(&p, cx))
                    .child(self.list_pane(&p, cx))
                    .child(self.reader(&p)),
            )
    }
}

pub fn run() {
    gpui_kit::application().with_assets(Assets).run(|cx| {
        gpui_kit::init(cx);
        cx.text_system()
            .add_fonts(FONTS.iter().map(|f| Cow::Borrowed(*f)).collect())
            .expect("bundled fonts load");
        let bounds = Bounds::centered(None, size(px(1320.), px(840.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_background: WindowBackgroundAppearance::MicaBackdrop,
            window_min_size: Some(size(px(900.), px(560.))),
            ..TitleBar::window_options()
        };
        gpui_kit::open_window(options, cx, |window, cx| {
            cx.new(|cx| CragApp::new(window, cx))
        })
        .expect("failed to open window");
        cx.activate(true);
    });
}
