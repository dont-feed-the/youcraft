//! Who may see a video or a list: the name of each visibility, the mark of a video that is not
//! public, and the menu that chooses one.

use leptos::prelude::*;
use youcraft_api::records::Visibility;

use crate::icons::{Glyph, Icon};
use crate::lang::tr;

/// The name of `visibility`.
pub fn visibility_name(visibility: Visibility) -> &'static str {
    match visibility {
        Visibility::Public => tr("Public"),
        Visibility::Unlisted => tr("Unlisted"),
        Visibility::Private => tr("Private"),
    }
}

/// The mark of a video that only some may see, as its card and its watch page show it: a padlock
/// for a private video, a link for an unlisted one, then the name of its visibility. A public
/// video has none.
#[component]
pub fn VisibilityMark(visibility: Visibility) -> impl IntoView {
    let icon = match visibility {
        Visibility::Public => None,
        Visibility::Unlisted => Some(Icon::Link),
        Visibility::Private => Some(Icon::Lock),
    };
    icon.map(|icon| {
        view! { <span class="visibility-mark"><Glyph icon/>{visibility_name(visibility)}</span> }
    })
}

/// The menu of visibilities, showing `chosen` and setting it; each option follows the signal,
/// so a menu shown again shows what will be sent.
#[component]
pub fn VisibilityChoice(chosen: RwSignal<Visibility>) -> impl IntoView {
    let choose = move |event: leptos::ev::Event| {
        if let Some(visibility) = Visibility::from_name(&event_target_value(&event)) {
            chosen.set(visibility);
        }
    };
    view! {
        <select class="field" aria-label=tr("Visibility") on:change=choose>
            {Visibility::ALL.map(|visibility| view! {
                <option value=visibility.as_str() selected=chosen.get_untracked() == visibility
                    prop:selected=move || chosen.get() == visibility>
                    {visibility_name(visibility)}
                </option>
            }).collect_view()}
        </select>
    }
}
