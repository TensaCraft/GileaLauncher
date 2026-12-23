//! What a Horizon build is, the Minecraft version it takes, the name it gets, and Create: the
//! build's first start brings the game.

use launcher_shared::Level;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use ui_kit::i18n::use_i18n;
use ui_kit::module::use_module_host;
use ui_kit::{
    Button, Dialog, DialogFooter, Field, LatestRequest, Select, SelectOption, TextInput, Variant, ipc,
    use_toasts,
};

use super::{Versions, VersionsState, begin, current, load};
use crate::dto::{CreateArgs, VersionDto};
use crate::version::newer;

/// Horizon's own pages, opened from the dialog.
const LINKS: [(&str, &str); 2] = [
    ("horizon_site", "https://playhorizon.dev"),
    ("horizon_source", "https://github.com/horizon-rust/horizon"),
];

/// The version chosen at first: the newest, else the first listed.
fn first_choice(versions: &[VersionDto]) -> Option<&str> {
    versions.iter().find(|v| v.newest).or_else(|| versions.first()).map(|v| v.minecraft.as_str())
}

/// The options of the versions' list; `newest` words the newest one's.
fn options(versions: &[VersionDto], newest: impl Fn(&str) -> String) -> Vec<SelectOption> {
    versions
        .iter()
        .map(|v| {
            let label = if v.newest { newest(&v.minecraft) } else { v.minecraft.clone() };
            SelectOption::new(v.minecraft.clone(), label)
        })
        .collect()
}

/// Whether `chosen` is behind a newest version the list names.
fn older(versions: &[VersionDto], chosen: &str) -> bool {
    versions.iter().any(|v| v.newest && newer(&v.minecraft, chosen))
}

/// The name following the version chosen: `wanted` while `name` is still the one `given` before,
/// so the player has not written their own.
fn follow(name: &str, given: &str, wanted: String) -> Option<String> {
    (name == given).then_some(wanted)
}

#[component]
pub fn CreateDialog(open: RwSignal<bool>) -> impl IntoView {
    let (i18n, toasts) = (use_i18n(), use_toasts());
    let host = use_module_host();
    let t = move |key: &'static str| Signal::derive(move || i18n.t(key));
    let name = RwSignal::new(String::new());
    let given = RwSignal::new(String::new());
    let versions = RwSignal::new(Versions::Loading);
    let chosen = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let creating = RwSignal::new(false);
    let loads = StoredValue::new_local(LatestRequest::new());
    let shown = StoredValue::new_local(LatestRequest::new());
    Effect::new(move |_| {
        if open.get() {
            // An answer to the window shown before is not for this one.
            begin(shown);
            creating.set(false);
            let start = i18n.t("horizon_default_name");
            name.set(start.clone());
            given.set(start);
            chosen.set(String::new());
            error.set(None);
            load(versions, loads);
        }
    });
    Effect::new(move |_| {
        if let Versions::Ready(list) = versions.get()
            && let Some(first) = first_choice(&list)
        {
            chosen.set(first.to_string());
        }
    });
    Effect::new(move |_| {
        let version = chosen.get();
        if version.is_empty() {
            return;
        }
        let wanted = i18n.tp("horizon_build_name", &[("version", version)]);
        if let Some(wanted) = follow(&name.get_untracked(), &given.get_untracked(), wanted) {
            name.set(wanted.clone());
            given.set(wanted);
        }
    });
    let listed = Signal::derive(move || match versions.get() {
        Versions::Ready(list) => list,
        _ => Vec::new(),
    });
    let create = move || {
        if creating.get_untracked() || chosen.with_untracked(String::is_empty) {
            return;
        }
        creating.set(true);
        let args = CreateArgs {
            name: name.get_untracked(),
            minecraft: chosen.get_untracked(),
            ..CreateArgs::default()
        };
        let request = begin(shown);
        spawn_local(async move {
            let answer = ipc::module_invoke::<_, Value>(crate::ID, "create", &args).await;
            // Whether the window that asked is still the one shown.
            let here = current(shown, request) && open.try_get_untracked() == Some(true);
            match answer {
                Ok(_) => {
                    toasts.show(Level::Success, i18n.t("horizon_created"), None);
                    if here {
                        let _ = open.try_set(false);
                        if let Some(host) = host {
                            host.go.run("/builds".to_string());
                        }
                    }
                }
                Err(e) if here => {
                    let _ = error.try_set(Some(i18n.error(&e)));
                }
                Err(e) => toasts.show(Level::Error, i18n.error(&e), None),
            }
            if current(shown, request) {
                let _ = creating.try_set(false);
            }
        });
    };
    let link = move |url: &'static str| {
        spawn_local(async move {
            let _ = ipc::invoke::<_, ()>("open_url", &serde_json::json!({ "url": url })).await;
        });
    };

    view! {
        <Dialog open=open title=t("horizon_kind_title") subtitle=t("horizon_dialog_subtitle") icon="rocket_launch">
            <DialogFooter slot>
                <Button variant=Variant::Ghost on_click=move |_| open.set(false)>{move || i18n.t("cancel")}</Button>
                <Button
                    variant=Variant::Primary
                    icon="add"
                    loading=Signal::derive(move || creating.get())
                    disabled=Signal::derive(move || chosen.with(String::is_empty))
                    on_click=move |_| create()
                >
                    {move || i18n.t("horizon_create")}
                </Button>
            </DialogFooter>
            <p class="hint" style="margin:0">{move || i18n.t("horizon_dialog_about")}</p>
            <p class="hint" style="margin:0">{move || i18n.t("horizon_dialog_account")}</p>
            <div class="wrap">
                {LINKS
                    .iter()
                    .map(|&(label, url)| view! {
                        <Button variant=Variant::Ghost icon="open_in_new" on_click=move |_| link(url)>
                            {move || i18n.t(label)}
                        </Button>
                    })
                    .collect_view()}
            </div>
            <Field label=t("horizon_version_label")>
                <Select
                    options=Signal::derive(move || {
                        options(&listed.get(), |v| i18n.tp("horizon_version_newest", &[("version", v.to_string())]))
                    })
                    value=chosen
                    disabled=Signal::derive(move || listed.with(Vec::is_empty))
                />
            </Field>
            <VersionsState versions=versions loads=loads />
            {move || {
                older(&listed.get(), &chosen.get())
                    .then(|| {
                        view! { <p class="hint" style="margin:0">{move || i18n.t("horizon_older_hint")}</p> }
                    })
            }}
            <Field label=t("version_name_label") error=Signal::derive(move || error.get())>
                <TextInput
                    value=name
                    autofocus=true
                    invalid=Signal::derive(move || error.get().is_some())
                    on_enter=Callback::new(move |()| create())
                />
            </Field>
        </Dialog>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(minecraft: &str, newest: bool) -> VersionDto {
        VersionDto { minecraft: minecraft.into(), newest, installed: false }
    }

    #[test]
    fn the_newest_is_chosen_and_labelled_and_an_older_one_is_told() {
        let list = [version("26.4.1", true), version("26.3", false)];
        assert_eq!(first_choice(&list), Some("26.4.1"));
        assert_eq!(first_choice(&list[1..]), Some("26.3"), "offline: what is here");
        assert_eq!(first_choice(&[]), None);
        let labels: Vec<(String, String)> =
            options(&list, |v| format!("{v} — newest")).into_iter().map(|o| (o.value, o.label)).collect();
        assert_eq!(labels, [("26.4.1".into(), "26.4.1 — newest".into()), ("26.3".into(), "26.3".into())]);
        assert!(older(&list, "26.3") && !older(&list, "26.4.1"));
        assert!(!older(&list[1..], "26.3"), "no newest known");
    }

    #[test]
    fn the_name_follows_the_version_until_the_player_writes_one() {
        let wanted = || "Horizon 26.3".to_string();
        assert_eq!(follow("Horizon 26.4.1", "Horizon 26.4.1", wanted()), Some(wanted()));
        assert_eq!(follow("Моя", "Horizon 26.4.1", wanted()), None);
    }
}
