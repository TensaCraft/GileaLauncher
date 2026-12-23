//! «Оновити версію гри» from a build's menu: the version it goes to and what it costs, then the
//! backend moves it (the game itself comes at the next Play).

use std::collections::BTreeSet;

use launcher_shared::{BuildDto, Level};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use ui_kit::i18n::use_i18n;
use ui_kit::{Button, Dialog, DialogFooter, DialogTone, LatestRequest, Variant, ipc, use_toasts};

use super::{Versions, VersionsState, load};
use crate::dto::{BuildArgs, VersionDto};
use crate::version::newer;

thread_local! {
    /// The build whose window was asked for.
    static ASKED: ArcRwSignal<Option<BuildDto>> = ArcRwSignal::new(None);
}

/// Opens the window for `build` (the menu's entry).
pub fn open(build: BuildDto) {
    ASKED.with(Clone::clone).set(Some(build));
}

/// The newest version the list names, when `build` does not play it yet (a build with no version
/// plays the newest); `None` in the outer sense when the list names no newest one.
fn target(build: Option<&str>, versions: &[VersionDto]) -> Option<Option<String>> {
    let newest = &versions.iter().find(|v| v.newest)?.minecraft;
    Some(build.filter(|v| newer(newest, v)).map(|_| newest.clone()))
}

#[component]
pub fn UpgradeHost() -> impl IntoView {
    let (i18n, toasts) = (use_i18n(), use_toasts());
    let asked = ASKED.with(Clone::clone);
    let open = RwSignal::new(false);
    let build = RwSignal::new(None::<BuildDto>);
    let versions = RwSignal::new(Versions::Loading);
    let error = RwSignal::new(None::<String>);
    // The builds whose upgrade is on its way: its window stays busy however often it is reopened.
    let running = RwSignal::new(BTreeSet::<String>::new());
    let busy = Signal::derive(move || {
        build.with(|b| b.as_ref().is_some_and(|b| running.with(|r| r.contains(&b.key))))
    });
    let loads = StoredValue::new_local(LatestRequest::new());
    let pending = asked.clone();
    Effect::new(move |_| {
        let Some(wanted) = pending.get() else { return };
        pending.set(None);
        build.set(Some(wanted));
        error.set(None);
        load(versions, loads);
        open.set(true);
    });
    let version = move || build.with(|b| b.as_ref().and_then(|b| b.version.clone())).unwrap_or_default();
    // What the build can move to, once the versions are in.
    let next = Signal::derive(move || match versions.get() {
        Versions::Ready(list) => target(Some(&version()), &list).flatten(),
        _ => None,
    });
    let upgrade = move |_| {
        let Some(key) = build.with_untracked(|b| b.as_ref().map(|b| b.key.clone())) else { return };
        let Some(version) = next.get_untracked() else { return };
        if running.try_update(|r| r.insert(key.clone())) != Some(true) {
            return;
        }
        error.set(None);
        spawn_local(async move {
            let args = BuildArgs { key: key.clone() };
            let answer = ipc::module_invoke::<_, Value>(crate::ID, "upgrade", &args).await;
            running.try_update(|r| r.remove(&key));
            // Whether the window is open on that build (it may have been closed and opened again).
            let here = open.try_get_untracked() == Some(true)
                && build.try_get_untracked().flatten().is_some_and(|b| b.key == key);
            match answer {
                Ok(done) => {
                    if here {
                        let _ = open.try_set(false);
                    }
                    let version = done["minecraft"].as_str().map_or(version, str::to_string);
                    toasts.show(Level::Success, i18n.tp("horizon_upgraded", &[("version", version)]), None);
                }
                Err(e) if here => {
                    let _ = error.try_set(Some(i18n.error(&e)));
                }
                Err(e) => toasts.show(Level::Error, i18n.error(&e), None),
            }
        });
    };
    let title = Signal::derive(move || i18n.t("horizon_upgrade"));
    let name = Signal::derive(move || build.with(|b| b.as_ref().map(|b| b.name.clone())));

    view! {
        <Dialog
            open=open
            title=title
            subtitle=MaybeProp::derive(move || name.get())
            icon="upgrade"
            tone=DialogTone::Warning
        >
            <DialogFooter slot>
                {move || match next.get() {
                    Some(version) => view! {
                        <Button variant=Variant::Ghost on_click=move |_| open.set(false)>
                            {move || i18n.t("cancel")}
                        </Button>
                        <Button
                            variant=Variant::Primary
                            icon="upgrade"
                            loading=busy
                            on_click=upgrade
                        >
                            {move || i18n.tp("horizon_upgrade_to", &[("version", version.clone())])}
                        </Button>
                    }
                        .into_any(),
                    None => view! {
                        <Button variant=Variant::Ghost on_click=move |_| open.set(false)>
                            {move || i18n.t("close")}
                        </Button>
                    }
                        .into_any(),
                }}
            </DialogFooter>
            <VersionsState versions=versions loads=loads />
            {move || match versions.get() {
                Versions::Ready(list) => Some(match target(Some(&version()), &list) {
                    Some(Some(new)) => {
                        let old = version();
                        let change = format!("{old} → {new}");
                        view! {
                            <p style="margin:0">{change}</p>
                            <p style="margin:0">
                                {move || i18n.tp("horizon_upgrade_worlds", &[("old", old.clone())])}
                            </p>
                            <p style="margin:0">{move || i18n.t("horizon_upgrade_mods")}</p>
                            <p style="margin:0">{move || i18n.t("horizon_upgrade_backup")}</p>
                        }
                            .into_any()
                    }
                    Some(None) => {
                        let version = Some(version()).filter(|v| !v.is_empty());
                        let version = version.unwrap_or_else(|| {
                            list.iter().find(|v| v.newest).map(|v| v.minecraft.clone()).unwrap_or_default()
                        });
                        view! {
                            <p style="margin:0">
                                {move || i18n.tp("horizon_up_to_date", &[("version", version.clone())])}
                            </p>
                        }
                            .into_any()
                    }
                    None => view! {
                        <div class="wrap">
                            <span class="hint">{move || i18n.t("horizon_newest_unknown")}</span>
                            <Button icon="refresh" on_click=move |_| load(versions, loads)>
                                {move || i18n.t("horizon_retry")}
                            </Button>
                        </div>
                    }
                        .into_any(),
                }),
                _ => None,
            }}
            {move || error.get().map(|e| view! { <div class="error">{e}</div> })}
        </Dialog>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_moves_only_to_a_newest_version_it_does_not_play() {
        let version =
            |minecraft: &str, newest| VersionDto { minecraft: minecraft.into(), newest, installed: true };
        let list = [version("26.4.1", true), version("26.3", false)];
        assert_eq!(target(Some("26.3"), &list), Some(Some("26.4.1".into())));
        assert_eq!(target(Some("26.4.1"), &list), Some(None));
        assert_eq!(target(Some(""), &list), Some(None), "plays the newest");
        assert_eq!(target(Some("26.5"), &list), Some(None), "never back");
        assert_eq!(target(Some("26.3"), &list[1..]), None, "offline: the newest is not known");
    }
}
