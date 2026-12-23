//! The Horizon module's UI: its card in the build wizard and the dialog that makes a Horizon build,
//! «Оновити версію гри» in a build's menu, and the mark on builds a newer version is out for.

mod badge;
mod create;
mod upgrade;

use launcher_shared::{AppError, BuildDto};
use leptos::prelude::*;
use ui_kit::i18n::use_i18n;
use ui_kit::ipc;
use ui_kit::module::{
    BuildActionRun, ModuleBuildAction, ModuleBuildBadge, ModuleBuildKind, ModuleOverlay, UiModule,
};
use ui_kit::{Button, LatestRequest};

use crate::dto::VersionDto;

pub struct HorizonUi;

impl UiModule for HorizonUi {
    fn id(&self) -> &'static str {
        crate::ID
    }

    fn locale_json(&self, lang: &str) -> Option<&'static str> {
        match lang {
            "uk_UA" => Some(include_str!("../../locales/uk_UA.json")),
            "en_US" => Some(include_str!("../../locales/en_US.json")),
            _ => None,
        }
    }

    fn build_kinds(&self) -> Vec<ModuleBuildKind> {
        vec![ModuleBuildKind {
            module: crate::ID,
            id: crate::ENGINE,
            title: "horizon_kind_title",
            desc: "horizon_kind_desc",
            icon: "rocket_launch",
            dialog: |open| view! { <create::CreateDialog open=open /> }.into_any(),
        }]
    }

    fn build_actions(&self) -> Vec<ModuleBuildAction> {
        vec![ModuleBuildAction {
            module: crate::ID,
            id: "horizon_upgrade",
            icon: "upgrade",
            label: "horizon_upgrade",
            run: BuildActionRun::Open(upgrade::open),
            applies: is_horizon,
        }]
    }

    fn overlays(&self) -> Vec<ModuleOverlay> {
        vec![ModuleOverlay { module: crate::ID, view: || view! { <upgrade::UpgradeHost /> }.into_any() }]
    }

    fn build_badges(&self) -> Vec<ModuleBuildBadge> {
        vec![ModuleBuildBadge {
            module: crate::ID,
            view: |key| view! { <badge::UpgradeBadge key=key /> }.into_any(),
        }]
    }
}

pub fn ui_module() -> Box<dyn UiModule> {
    Box::new(HorizonUi)
}

fn is_horizon(build: &BuildDto) -> bool {
    build.engine.as_deref() == Some(crate::ENGINE)
}

/// The versions `versions` answered with, as a dialog shows them while it waits for them.
#[derive(Debug, Clone, PartialEq)]
enum Versions {
    Loading,
    Failed(AppError),
    Ready(Vec<VersionDto>),
}

/// Numbers a dialog's requests: only the last one's answer changes what it shows.
type Latest = StoredValue<LatestRequest, LocalStorage>;

fn begin(latest: Latest) -> u64 {
    latest.try_with_value(LatestRequest::begin).unwrap_or_default()
}

fn current(latest: Latest, request: u64) -> bool {
    latest.try_with_value(|l| l.is_current(request)).unwrap_or(false)
}

/// Asks the backend for the versions into `into`.
fn load(into: RwSignal<Versions>, loads: Latest) {
    let request = begin(loads);
    into.set(Versions::Loading);
    leptos::task::spawn_local(async move {
        let answer = ipc::module_invoke::<_, Vec<VersionDto>>(crate::ID, "versions", &()).await;
        if current(loads, request) {
            let _ = into.try_set(answer.map_or_else(Versions::Failed, Versions::Ready));
        }
    });
}

/// The line a dialog shows while the versions are looked for, or their error with another try.
#[component]
fn VersionsState(versions: RwSignal<Versions>, loads: Latest) -> impl IntoView {
    let i18n = use_i18n();
    move || match versions.get() {
        Versions::Loading => Some(
            view! { <p class="hint" style="margin:0">{move || i18n.t("horizon_versions_loading")}</p> }
                .into_any(),
        ),
        Versions::Failed(e) => Some(
            view! {
                <div class="wrap">
                    <span class="error">{move || i18n.error(&e)}</span>
                    <Button icon="refresh" on_click=move |_| load(versions, loads)>
                        {move || i18n.t("horizon_retry")}
                    </Button>
                </div>
            }
            .into_any(),
        ),
        Versions::Ready(_) => None,
    }
}
