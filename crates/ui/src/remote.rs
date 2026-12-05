//! The browser's side of the TV layout ([`crate::tv`]): the remote's keys, and where the focus
//! goes.
//!
//! An arrow moves the focus to the nearest stop its way, and the page scrolls to put it in
//! view: in the middle, or at the top for a stop as tall as the screen, as the player. Left and
//! Right stay with a stop that keeps them (`data-stop="keeps-left-right"`: the player seeks with
//! them) and with a text field that has text; an open menu or dialog keeps the focus within it.
//! The arrows are taken before anything else hears them, so that nothing else acts on them too.
//! Back closes what is open, else leaves full screen, else goes back, else, on the home page,
//! leaves the app; it acts once every other handler of the key has had its turn, and a menu or a
//! dialog that closed claims it.
//!
//! After every change of page, once the page shows its stops, the focus goes to the `[data-stop]`
//! linking to the page just left, as after going back, else to the page's first one.

use leptos::prelude::*;

/// The remote's keys and the focus, while the page is in the TV layout; nothing otherwise.
#[component]
pub fn Remote() -> impl IntoView {
    #[cfg(feature = "hydrate")]
    if crate::tv::Tv::current() {
        inside::start();
    }
}

#[cfg(feature = "hydrate")]
mod inside {
    use std::time::Duration;

    use leptos::prelude::*;
    use leptos_router::hooks::use_location;
    use send_wrapper::SendWrapper;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::prelude::Closure;
    use web_sys::{Document, Element, HtmlElement, KeyboardEvent};
    use youcraft_api::routes;
    use youcraft_player::keys;

    use crate::tv::{Direction, Rect, nearest};

    /// What can take the focus; those with a negative `tabindex` are left out afterwards. A link
    /// to another site is no stop: a TV's app has no way back from there.
    const FOCUSABLE: &str = "a[href]:not([href^=\"http:\"]):not([href^=\"https:\"]):not([href^=\"//\"]), \
                             button:not([disabled]), input:not([disabled]), \
                             select:not([disabled]), textarea:not([disabled]), [tabindex]";
    /// What keeps the focus within it while it is open.
    const CONFINING: &str = "[role=\"menu\"], [aria-modal=\"true\"]";
    /// The value of `data-stop` of a stop that keeps Left and Right for itself.
    const KEEPS_LEFT_RIGHT: &str = "keeps-left-right";
    /// How often, and how many times, a new page is looked at for its stops.
    const SETTLE_EVERY: Duration = Duration::from_millis(100);
    const SETTLE_TRIES: u32 = 40;

    /// Listen to the remote, and follow the changes of page, until the site goes.
    pub fn start() {
        let arrows = Closure::<dyn Fn(KeyboardEvent)>::new(on_arrow);
        let options = web_sys::AddEventListenerOptions::new();
        options.set_capture(true);
        let window = web_sys::window();
        if let Some(window) = &window {
            let _ = window.add_event_listener_with_callback_and_add_event_listener_options(
                "keydown",
                arrows.as_ref().unchecked_ref(),
                &options,
            );
        }
        let back = window_event_listener(leptos::ev::keydown, on_back);
        let held = SendWrapper::new((window, arrows));
        on_cleanup(move || {
            let (window, arrows) = held.take();
            if let Some(window) = window {
                let _ = window.remove_event_listener_with_callback_and_bool(
                    "keydown",
                    arrows.as_ref().unchecked_ref(),
                    true,
                );
            }
            back.remove();
        });

        let location = use_location();
        let left = StoredValue::new(None::<String>);
        Effect::new(move |_| {
            let search = location.search.get();
            let query = if search.is_empty() { "" } else { "?" };
            let here = format!("{}{query}{search}", location.pathname.get());
            let came_from = left.get_value();
            // The path and the query change one after the other: one change of page.
            if came_from.as_ref() == Some(&here) {
                return;
            }
            left.set_value(Some(here));
            // What shows now, the focus included, is the page left behind's, or the masthead's.
            // On the first page, nothing is left behind.
            let behind = Behind {
                focus: focused(),
                areas: match came_from {
                    Some(_) => stops().into_iter().map(|stop| stop.area).collect(),
                    None => Vec::new(),
                },
            };
            settle(came_from, behind, SETTLE_TRIES);
        });
    }

    fn document() -> Option<Document> {
        web_sys::window()?.document()
    }

    /// The key `event` names, a remote's named as the standard names them.
    fn key_of(event: &KeyboardEvent) -> String {
        keys::name(&event.key(), event.key_code()).to_owned()
    }

    fn on_arrow(event: KeyboardEvent) {
        if event.ctrl_key() || event.alt_key() || event.meta_key() {
            return;
        }
        let Some(direction) = Direction::of(&key_of(&event)) else {
            return;
        };
        let active = focused();
        if direction.horizontal()
            && let Some(active) = &active
            && keeps_left_right(active)
        {
            return;
        }
        event.prevent_default();
        event.stop_propagation();
        match active {
            Some(active) => step(&active, direction),
            None => {
                let stops = stops();
                if let Some(first) = first_of_page(&stops).or(stops.first()) {
                    first.enter();
                }
            }
        }
    }

    fn on_back(event: KeyboardEvent) {
        if !keys::dismisses(&key_of(&event)) {
            return;
        }
        // Every other handler of the key has its turn first.
        let event = SendWrapper::new(event);
        set_timeout(
            move || {
                if !event.default_prevented() {
                    back();
                }
            },
            Duration::ZERO,
        );
    }

    /// Leave full screen, else go back a page, else leave the app from the home page.
    fn back() {
        let Some(document) = document() else {
            return;
        };
        if document.fullscreen_element().is_some() {
            document.exit_fullscreen();
            return;
        }
        let Some(window) = web_sys::window() else {
            return;
        };
        let home = window.location().pathname().ok().as_deref() == Some(routes::HOME);
        let history = window.history().ok();
        if home {
            leave();
        } else if let Some(history) = history.filter(|history| history.length().unwrap_or(0) > 1) {
            let _ = history.back();
        } else {
            crate::browser::go(routes::HOME);
        }
    }

    /// Close the app the page runs in, on a TV that offers it (`tizen.application`).
    fn leave() {
        use js_sys::{Function, Reflect};
        use wasm_bindgen::JsValue;

        let get = |on: &JsValue, name: &str| Reflect::get(on, &JsValue::from_str(name)).ok();
        let call = |on: &JsValue, name: &str| {
            get(on, name)
                .and_then(|method| method.dyn_into::<Function>().ok())
                .and_then(|method| method.call0(on).ok())
        };
        let Some(window) = web_sys::window() else {
            return;
        };
        let application = get(&window, "tizen")
            .filter(|tizen| tizen.is_object())
            .and_then(|tizen| get(&tizen, "application"))
            .filter(JsValue::is_object);
        if let Some(current) = application.and_then(|application| {
            call(&application, "getCurrentApplication").filter(JsValue::is_object)
        }) {
            let _ = call(&current, "exit");
        }
    }

    /// The element that has the focus, if any has.
    fn focused() -> Option<Element> {
        let document = document()?;
        let active = document.active_element()?;
        let body: Option<Element> = document.body().map(Into::into);
        (Some(&active) != body.as_ref()).then_some(active)
    }

    /// Whether `element`, focused, keeps Left and Right for itself: within a stop that keeps
    /// them, or a text field with text in it.
    fn keeps_left_right(element: &Element) -> bool {
        let stop = element.closest("[data-stop]").ok().flatten();
        if stop
            .and_then(|stop| stop.get_attribute("data-stop"))
            .as_deref()
            == Some(KEEPS_LEFT_RIGHT)
        {
            return true;
        }
        if let Some(field) = element.dyn_ref::<web_sys::HtmlInputElement>() {
            return !field.value().is_empty();
        }
        element
            .dyn_ref::<web_sys::HtmlTextAreaElement>()
            .is_some_and(|field| !field.value().is_empty())
    }

    /// One stop: the element focused to enter it, and the element whose box stands for it.
    struct Stop {
        focus: HtmlElement,
        area: Element,
    }

    impl Stop {
        fn rect(&self) -> Rect {
            rect(&self.area)
        }

        /// Focus it, and scroll it into view: at the top if it is about as tall as the screen,
        /// else in the middle.
        fn enter(&self) {
            let options = web_sys::FocusOptions::new();
            options.set_prevent_scroll(true);
            let _ = self.focus.focus_with_options(&options);
            let height = web_sys::window()
                .and_then(|window| window.inner_height().ok())
                .and_then(|height| height.as_f64())
                .unwrap_or(0.0);
            let box_ = self.rect();
            let block = if box_.bottom - box_.top >= 0.8 * height {
                web_sys::ScrollLogicalPosition::Start
            } else {
                web_sys::ScrollLogicalPosition::Center
            };
            let scroll = web_sys::ScrollIntoViewOptions::new();
            scroll.set_block(block);
            scroll.set_inline(web_sys::ScrollLogicalPosition::Nearest);
            self.area
                .scroll_into_view_with_scroll_into_view_options(&scroll);
        }
    }

    fn rect(element: &Element) -> Rect {
        let rect = element.get_bounding_client_rect();
        Rect {
            left: rect.left(),
            top: rect.top(),
            right: rect.right(),
            bottom: rect.bottom(),
        }
    }

    /// The stop `element` belongs to: its `[data-stop]`, or itself.
    fn area_of(element: &Element) -> Element {
        element
            .closest("[data-stop]")
            .ok()
            .flatten()
            .unwrap_or_else(|| element.clone())
    }

    /// The stops shown, in the order of the document, within the open menu or dialog if there
    /// is one.
    fn stops() -> Vec<Stop> {
        let Some(document) = document() else {
            return Vec::new();
        };
        let scope: Option<Element> = document
            .query_selector(CONFINING)
            .ok()
            .flatten()
            .or_else(|| document.document_element());
        let Some(found) = scope.and_then(|scope| scope.query_selector_all(FOCUSABLE).ok()) else {
            return Vec::new();
        };
        let mut stops: Vec<Stop> = Vec::new();
        for index in 0..found.length() {
            let Some(focus) = found
                .item(index)
                .and_then(|node| node.dyn_into::<HtmlElement>().ok())
            else {
                continue;
            };
            if focus.tab_index() < 0 {
                continue;
            }
            let area = area_of(&focus);
            let shown = {
                let rect = rect(&area);
                rect.right > rect.left && rect.bottom > rect.top
            };
            let known = stops.iter().any(|stop| stop.area == area);
            if shown && !known {
                stops.push(Stop { focus, area });
            }
        }
        stops
    }

    /// Move the focus from `active` to the nearest stop `direction`'s way, if there is one.
    fn step(active: &Element, direction: Direction) {
        let stops = stops();
        let from = rect(&area_of(active));
        let rects: Vec<Rect> = stops.iter().map(Stop::rect).collect();
        if let Some(stop) = nearest(from, &rects, direction).and_then(|index| stops.get(index)) {
            stop.enter();
        }
    }

    /// The first `[data-stop]` of `stops`.
    fn first_of_page<'s>(stops: impl IntoIterator<Item = &'s Stop>) -> Option<&'s Stop> {
        stops
            .into_iter()
            .find(|stop| stop.area.has_attribute("data-stop"))
    }

    /// The `[data-stop]` of `stops` that links to `address`.
    fn linking_to<'s>(
        stops: impl IntoIterator<Item = &'s Stop>,
        address: &str,
    ) -> Option<&'s Stop> {
        let selector = format!("a[href=\"{}\"]", address.replace(['"', '\\'], ""));
        stops.into_iter().find(|stop| {
            stop.area.has_attribute("data-stop")
                && stop.area.query_selector(&selector).ok().flatten().is_some()
        })
    }

    /// What showed as the page changed: the element that had the focus, and the stops' areas.
    struct Behind {
        focus: Option<Element>,
        areas: Vec<Element>,
    }

    /// Once the new page shows its own stops, focus the one linking to `came_from`, else its
    /// first `[data-stop]`, looking again `tries` times while it has neither; on the last try,
    /// any first stop. The page left behind may show a while longer, so its stops are never
    /// chosen; and nothing moves once something has taken the focus since.
    fn settle(came_from: Option<String>, behind: Behind, tries: u32) {
        if focused().is_some_and(|active| Some(&active) != behind.focus.as_ref()) {
            return;
        }
        let all = stops();
        let fresh = || all.iter().filter(|stop| !behind.areas.contains(&stop.area));
        let chosen = came_from
            .as_deref()
            .and_then(|address| linking_to(fresh(), address))
            .or_else(|| first_of_page(fresh()))
            .or_else(|| (tries == 0).then(|| all.first()).flatten());
        match chosen {
            Some(stop) => stop.enter(),
            None if tries > 0 => {
                set_timeout(move || settle(came_from, behind, tries - 1), SETTLE_EVERY);
            }
            None => {}
        }
    }
}
