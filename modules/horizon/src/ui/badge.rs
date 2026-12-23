//! The mark on a build's card and row when a newer Minecraft is out for it: asked once, and again
//! when the builds change; an error shows nothing.

use std::cell::Cell;
use std::collections::BTreeMap;

use launcher_shared::names;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use ui_kit::Icon;
use ui_kit::i18n::use_i18n;
use ui_kit::ipc;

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

#[component]
pub fn UpgradeBadge(key: String) -> impl IntoView {
    let i18n = use_i18n();
    if !ASKED.with(|asked| asked.replace(true)) {
        ipc::listen::<Value>(names::BUILDS, |_| refresh());
        refresh();
    }
    let updates = UPDATES.with(Clone::clone);
    move || {
        updates.with(|u| u.get(&key).cloned()).map(|version| {
            let tip = i18n.tp("horizon_badge_tip", &[("version", version)]);
            view! {
                <span class="sync-mark" role="img" aria-label=tip.clone() data-tip=tip data-tip-side="top">
                    <Icon name="upgrade" />
                </span>
            }
        })
    }
}
