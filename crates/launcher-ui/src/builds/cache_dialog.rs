//! «Очистити кеш»: what a build's folder holds that mods make again by themselves, listed with
//! all of it ticked. What the player clears goes to the Recycle Bin (the backend decides what may
//! be offered: the player's own data is never in the list).

use launcher_shared::{BuildDto, CacheItem, CachesCleared, Level, units};
use leptos::prelude::*;
use leptos::task::spawn_local;
use ui_kit::i18n::{I18nCtx, use_i18n};
use ui_kit::{Button, Checkbox, Dialog, DialogFooter, Toasts, Variant, ipc, use_toasts};

use super::build_subtitle;
use super::dialogs::use_build_dialogs;
use crate::store::{AppStore, use_store};

#[derive(serde::Serialize)]
struct KeyArgs {
    key: String,
}

#[derive(serde::Serialize)]
struct ClearArgs {
    key: String,
    paths: Vec<String>,
}

type Row = (CacheItem, RwSignal<bool>);

/// «Aeronautics · Fabric 1.21.1»: the build's name, then its client and version.
pub fn named_subtitle(build: &BuildDto) -> String {
    let rest = build_subtitle(build);
    if rest.is_empty() { build.name.clone() } else { format!("{} · {rest}", build.name) }
}

/// Every row ticked: nothing to tick means «Вибрати все» is off.
pub fn all_chosen(chosen: impl IntoIterator<Item = bool>) -> bool {
    let mut any = false;
    for on in chosen {
        if !on {
            return false;
        }
        any = true;
    }
    any
}

/// How many rows are ticked and the bytes in them.
pub fn chosen_total<'a>(rows: impl IntoIterator<Item = (&'a CacheItem, bool)>) -> (usize, u64) {
    rows.into_iter()
        .filter(|(_, on)| *on)
        .fold((0, 0), |(count, bytes), (item, _)| (count + 1, bytes + item.size))
}

/// The paths of the ticked rows, in the list's order.
pub fn chosen_paths<'a>(rows: impl IntoIterator<Item = (&'a CacheItem, bool)>) -> Vec<String> {
    rows.into_iter().filter(|(_, on)| *on).map(|(item, _)| item.path.clone()).collect()
}

/// Which search and which clear the dialog is on: an answer belongs to the request that asked, and
/// the dialog never takes one for another build's (or another opening's).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Requests {
    current: u64,
    /// The request whose clear is running.
    working: Option<u64>,
}

impl Requests {
    /// A new search (an opening, or looking again): the older answers are dropped.
    fn begin(&mut self) -> u64 {
        self.current += 1;
        self.current
    }

    fn is_current(&self, id: u64) -> bool {
        self.current == id
    }

    /// Starts the clear of the request now shown; `None` when that one is at work already.
    fn start_clear(&mut self) -> Option<u64> {
        (self.working != Some(self.current)).then(|| {
            self.working = Some(self.current);
            self.current
        })
    }

    /// The clear of request `id` ended; whether the dialog still shows that request.
    fn end_clear(&mut self, id: u64) -> bool {
        if self.working == Some(id) {
            self.working = None;
        }
        self.is_current(id)
    }

    /// The clear of the request now shown runs (another's does not show here).
    fn busy(&self) -> bool {
        self.working == Some(self.current)
    }
}

/// State of the dialog; opened through `BuildDialogs::caches`.
#[derive(Clone, Copy)]
pub struct CacheDialog {
    open: RwSignal<bool>,
    build: RwSignal<Option<BuildDto>>,
    /// `None` while the folder is being searched.
    rows: RwSignal<Option<Vec<Row>>>,
    all: RwSignal<bool>,
    requests: RwSignal<Requests>,
    /// The rows' switches live as long as the page that made the dialog, not the call that fills them.
    owner: StoredValue<Option<Owner>>,
    store: AppStore,
    i18n: I18nCtx,
    toasts: Toasts,
}

impl CacheDialog {
    pub fn new() -> CacheDialog {
        CacheDialog {
            open: RwSignal::new(false),
            build: RwSignal::new(None),
            rows: RwSignal::new(None),
            all: RwSignal::new(false),
            requests: RwSignal::new(Requests::default()),
            owner: StoredValue::new(Owner::current()),
            store: use_store(),
            i18n: use_i18n(),
            toasts: use_toasts(),
        }
    }

    /// Opens the dialog for `build` and looks for its caches.
    pub fn show(&self, build: BuildDto) {
        self.build.set(Some(build));
        self.open.set(true);
        self.search();
    }

    /// Looks for the open build's caches (all of them ticked); an answer that arrives after another
    /// search began is dropped.
    fn search(&self) {
        let Some(key) = self.build.with_untracked(|b| b.as_ref().map(|b| b.key.clone())) else { return };
        let id = self.requests.try_update(Requests::begin).unwrap_or_default();
        self.rows.set(None);
        let this = *self;
        spawn_local(async move {
            let found = ipc::invoke::<_, Vec<CacheItem>>("build_caches", &KeyArgs { key }).await;
            if !this.requests.try_with_untracked(|r| r.is_current(id)).unwrap_or(false) {
                return;
            }
            match found {
                Ok(items) => {
                    let make = || RwSignal::new(true);
                    let rows = items
                        .into_iter()
                        .map(|item| {
                            let on =
                                this.owner.with_value(|o| o.as_ref().map_or_else(make, |o| o.with(make)));
                            (item, on)
                        })
                        .collect();
                    let _ = this.rows.try_set(Some(rows));
                }
                Err(e) => {
                    let _ = this.open.try_set(false);
                    this.toasts.show(Level::Error, this.i18n.error(&e), None);
                }
            }
        });
    }

    /// The ticked rows, read as they are now.
    fn ticked(&self) -> (usize, u64) {
        self.rows.with(|rows| {
            let rows = rows.iter().flatten();
            chosen_total(rows.map(|(item, on)| (item, on.get())))
        })
    }

    /// Whether the game of the open build runs (the store follows the game's events).
    fn game_runs(&self) -> bool {
        let key = self.build.with(|b| b.as_ref().map(|b| b.key.clone()));
        self.store.builds.with(|builds| builds.iter().any(|b| Some(&b.key) == key.as_ref() && b.running))
    }

    fn clear(&self) {
        let Some(build) = self.build.get_untracked() else { return };
        let paths = self.rows.with_untracked(|rows| {
            chosen_paths(rows.iter().flatten().map(|(item, on)| (item, on.get_untracked())))
        });
        if paths.is_empty() || self.game_runs() {
            return;
        }
        let Some(id) = self.requests.try_update(Requests::start_clear).flatten() else { return };
        let this = *self;
        spawn_local(async move {
            let result =
                ipc::invoke::<_, CachesCleared>("build_caches_clear", &ClearArgs { key: build.key, paths })
                    .await;
            // The dialog may show another build by now: then it is left as it is.
            let shown = this.requests.try_update(|r| r.end_clear(id)).unwrap_or(false);
            let (i18n, toasts) = (this.i18n, this.toasts);
            match result {
                Ok(done) => {
                    if shown {
                        let _ = this.open.try_set(false);
                    }
                    if done.cleared > 0 {
                        let size = units::size(done.freed, &i18n.lang());
                        toasts.show(Level::Success, i18n.tp("cache_cleared", &[("size", size)]), None);
                    }
                    if !done.failed.is_empty() {
                        let count = done.failed.len().to_string();
                        toasts.show(Level::Warning, i18n.tp("cache_clear_failed", &[("count", count)]), None);
                    }
                }
                Err(e) => {
                    crate::shell::failure::failure_toast(toasts, i18n, i18n.error(&e), &e);
                    // A row that is stale made it fail: the list is made again, not retried as it is.
                    if shown && this.open.try_get_untracked().unwrap_or(false) {
                        this.search();
                    }
                }
            }
        });
    }
}

#[component]
pub fn CacheDialogHost() -> impl IntoView {
    let c = use_build_dialogs().caches;
    let i18n = c.i18n;
    let t = move |key: &'static str| Signal::derive(move || i18n.t(key));
    let size = move |bytes: u64| units::size(bytes, &i18n.lang());
    // «Вибрати все» follows the rows, and sets them all when it is pressed.
    Effect::new(move |_| {
        let on = c.rows.with(|rows| all_chosen(rows.iter().flatten().map(|(_, on)| on.get())));
        c.all.set(on);
    });
    let set_all = Callback::new(move |on: bool| {
        c.rows.with_untracked(|rows| rows.iter().flatten().for_each(|(_, row)| row.set(on)));
    });
    // The game of the build stops while the dialog is open: its folder is free now, and what it
    // wrote is in the list to see again.
    Effect::new(move |prev: Option<(Option<String>, bool)>| {
        let key = c.build.with(|b| b.as_ref().map(|b| b.key.clone()));
        let runs = c.game_runs();
        if let Some((before, true)) = &prev
            && *before == key
            && !runs
            && c.open.get_untracked()
        {
            c.search();
        }
        (key, runs)
    });
    let empty = move || c.rows.with(|rows| rows.as_ref().is_some_and(Vec::is_empty));
    let nothing_chosen = Signal::derive(move || c.ticked().0 == 0);
    let working = Signal::derive(move || c.requests.get().busy());
    let blocked = Signal::derive(move || c.game_runs() || nothing_chosen.get());
    view! {
        <Dialog
            open=c.open
            title=t("build_clear_cache")
            subtitle=Signal::derive(move || c.build.with(|b| b.as_ref().map(named_subtitle).unwrap_or_default()))
            icon="cleaning_services"
        >
            <DialogFooter slot>
                <Button variant=Variant::Ghost on_click=move |_| c.open.set(false)>
                    {move || i18n.t(if empty() { "close" } else { "cancel" })}
                </Button>
                {move || {
                    (!empty())
                        .then(|| {
                            view! {
                                <Button
                                    variant=Variant::Primary
                                    icon="cleaning_services"
                                    loading=working
                                    disabled=blocked
                                    on_click=move |_| c.clear()
                                >
                                    {move || i18n.t("cache_clear_action")}
                                </Button>
                            }
                        })
                }}
            </DialogFooter>
            {move || match c.rows.get() {
                None => view! { <div class="hint">{move || i18n.t("cache_loading")}</div> }.into_any(),
                Some(rows) if rows.is_empty() => view! { <p style="margin:0">{move || i18n.t("cache_none")}</p> }.into_any(),
                Some(rows) => {
                    view! {
                        <p style="margin:0">{move || i18n.t("cache_dialog_intro")}</p>
                        <Checkbox checked=c.all label=t("cache_select_all") on_change=set_all />
                        <div class="cache-list">
                            {rows
                                .into_iter()
                                .map(|(item, on)| {
                                    let meta = i18n
                                        .tp("cache_meta", &[("size", size(item.size)), ("count", item.files.to_string())]);
                                    view! {
                                        <div class="cache-row">
                                            <Checkbox checked=on label=item.path.clone() />
                                            <div class="hint">{meta}</div>
                                            {(!item.known)
                                                .then(|| view! { <div class="hint">{move || i18n.t("cache_unknown_hint")}</div> })}
                                        </div>
                                    }
                                })
                                .collect_view()}
                        </div>
                        <div class="hint">
                            {move || {
                                let (count, bytes) = c.ticked();
                                i18n.tp("cache_chosen", &[("count", count.to_string()), ("size", size(bytes))])
                            }}
                        </div>
                        {move || c.game_runs().then(|| view! { <div class="hint">{move || i18n.t("cache_close_game_first")}</div> })}
                    }
                        .into_any()
                }
            }}
        </Dialog>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &str, size: u64) -> CacheItem {
        CacheItem { path: path.into(), size, files: 1, folder: false, known: true }
    }

    #[test]
    fn select_all_is_on_only_when_every_row_is_ticked() {
        assert!(all_chosen([true, true]));
        assert!(!all_chosen([true, false]));
        assert!(!all_chosen([]), "nothing found: nothing is chosen");
    }

    #[test]
    fn the_subtitle_names_the_build_first() {
        let mut build = BuildDto {
            name: "Aeronautics".into(),
            client: Some("Fabric".into()),
            version: Some("1.21.1".into()),
            ..BuildDto::default()
        };
        assert_eq!(named_subtitle(&build), "Aeronautics · Fabric 1.21.1");
        build.client = None;
        build.version = None;
        assert_eq!(named_subtitle(&build), "Aeronautics");
    }

    #[test]
    fn an_answer_belongs_to_the_request_that_asked() {
        let mut r = Requests::default();
        let a = r.begin();
        assert_eq!(r.start_clear(), Some(a));
        assert_eq!(r.start_clear(), None, "the same dialog clears once at a time");
        assert!(r.busy());
        // Another build is opened while A's clear runs: no spinner for it, A's end leaves it alone.
        let b = r.begin();
        assert!(!r.busy(), "A's clear does not show in B's dialog");
        assert!(!r.end_clear(a), "A's end does not close B's dialog");
        assert!(!r.busy() && r.is_current(b));
        assert_eq!(r.start_clear(), Some(b));
        assert!(r.end_clear(b), "B's own end is its dialog's");
        assert!(!r.busy());
        // Looking again after a failure drops the older answers.
        let c = r.begin();
        assert!(!r.is_current(b) && r.is_current(c));
    }

    #[test]
    fn the_chosen_line_counts_the_ticked_rows_only() {
        let rows = [item(".cache", 65), item("usercache.json", 1), item("x_cache", 20)];
        let ticks = [true, false, true];
        assert_eq!(chosen_total(rows.iter().zip(ticks)), (2, 85));
        assert_eq!(chosen_paths(rows.iter().zip(ticks)), [".cache", "x_cache"]);
        assert_eq!(chosen_total(rows.iter().zip([false; 3])), (0, 0));
    }
}
