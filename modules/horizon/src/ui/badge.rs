//! The mark on a build's card and row when a newer Minecraft is out for it: a button that opens
//! «Оновити версію гри». Asked once, and again when the builds change or a start fails; an error
//! shows nothing.

use std::cell::Cell;
use std::collections::BTreeMap;

use launcher_shared::{ActivityEntry, BuildsSnapshot, Level, names};
use leptos::ev::MouseEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use ui_kit::i18n::use_i18n;
use ui_kit::{Icon, ipc, sound};

use super::upgrade;

thread_local! {
    /// Each build a newer version is out for, with that version.
    static UPDATES: ArcRwSignal<BTreeMap<String, String>> = ArcRwSignal::new(BTreeMap::new());
    static ASKED: Cell<bool> = const { Cell::new(false) };
}

fn refresh() {
    spawn_local(async {
        if let Ok(updates) =
            ipc::module_invoke::<_, BTreeMap<String, String>>(crate::ID, "updates", &()).await
        {
            UPDATES.with(Clone::clone).set(updates);
        }
    });
}

/// Opens the upgrade window of build `key`, as the list has it now.
fn open(key: String) {
    spawn_local(async move {
        if let Ok(snapshot) = ipc::call::<BuildsSnapshot>("builds_list").await
            && let Some(build) = snapshot.builds.into_iter().find(|b| b.key == key)
        {
            upgrade::open(build);
        }
    });
}

#[component]
pub fn UpgradeBadge(key: String) -> impl IntoView {
    let i18n = use_i18n();
    if !ASKED.with(|asked| asked.replace(true)) {
        ipc::listen::<Value>(names::BUILDS, |_| refresh());
        // A start that failed may still have looked at the newest version.
        ipc::listen::<ActivityEntry>(names::ACTIVITY, |entry| {
            if entry.level == Level::Error {
                refresh();
            }
        });
        refresh();
    }
    let updates = UPDATES.with(Clone::clone);
    move || {
        updates.with(|u| u.get(&key).cloned()).map(|version| {
            let tip = i18n.tp("horizon_badge_tip", &[("version", version)]);
            let key = key.clone();
            view! {
                <button
                    type="button"
                    class="sync-mark"
                    aria-label=tip.clone()
                    data-tip=tip
                    data-tip-side="top"
                    // Not the card's or the row's own click.
                    on:click=move |ev: MouseEvent| {
                        ev.stop_propagation();
                        sound::play_click();
                        open(key.clone());
                    }
                >
                    <Icon name="upgrade" />
                </button>
            }
        })
    }
}
