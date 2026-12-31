//! Tests of the layout in the smallest window.

use gpui_kit::{Bounds, Pixels, Point, Size};

use super::*;
use crate::MIN_WINDOW_SIZE;

/// The position of the tab with the history of a release.
const HISTORY: usize = 3;

impl TestApp<'_> {
    fn resize(&mut self, size: Size<Pixels>) {
        self.cx.simulate_window_resize(self.window, size);
        self.settle();
    }

    /// Draws the window until the areas have their final widths.
    fn settle(&mut self) {
        for _ in 0..3 {
            self.has("window");
            self.cx.run_until_parked();
        }
    }

    fn bounds(&mut self, id: impl Into<ElementId>) -> Bounds<Pixels> {
        let id = id.into();
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.find(id).bounds()
            })
            .unwrap()
    }

    /// Requires that an element is completely between two edges.
    fn assert_between(&mut self, id: impl Into<ElementId>, left: Pixels, right: Pixels) {
        let id = id.into();
        let bounds = self.bounds(id.clone());
        assert!(
            bounds.left() >= left && bounds.right() <= right,
            "{id:?} is at {bounds:?}, and not between {left:?} and {right:?}"
        );
        assert!(bounds.size.width > px(0.), "{id:?} has no width");
    }

    fn assert_width(&mut self, id: &'static str, expected: Pixels) {
        // A border can take one pixel.
        let width = self.bounds(id).size.width;
        assert!((width - expected).abs() <= px(1.), "{id} has {width:?}");
    }

    /// Moves the edge of the details to the left as far as possible.
    fn widen_details(&mut self, details: &'static str) {
        let bounds = self.bounds(details);
        let (edge, height) = (bounds.left(), bounds.center().y);
        self.drag(point(edge, height), point(px(230.), height));
    }

    fn drag(&mut self, from: Point<Pixels>, to: Point<Pixels>) {
        self.cx
            .update_window(self.window, |_, window, cx| window.drag(from, to, cx))
            .unwrap();
        self.settle();
    }
}

#[gpui_kit::test]
fn the_smallest_window_shows_the_buttons_of_a_release(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.resize(MIN_WINDOW_SIZE);
    app.open("staging");
    app.press("cmd-6");
    app.press("end");
    app.click(HISTORY);
    app.settle();
    for id in ["close-release", "upgrade", "uninstall"] {
        app.assert_between(id, px(0.), MIN_WINDOW_SIZE.width);
    }
    app.assert_between(("roll-back", 3_u32), px(0.), MIN_WINDOW_SIZE.width);
    app.click(("roll-back", 3_u32));
    assert!(app.has("perform"));
}

#[gpui_kit::test]
fn the_columns_of_the_releases_do_not_overlap(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    for namespaces in [Namespaces::Some(vec!["shop".to_owned()]), Namespaces::All] {
        app.model(|model, cx| model.set_namespaces(namespaces, cx));
        app.press("cmd-6");
        app.press("home");
        for size in [size(px(1_440.), px(900.)), MIN_WINDOW_SIZE] {
            app.resize(size);
            let details = app.bounds("release-details").left();
            let mut end = px(0.);
            let mut count = 0_usize;
            while app.has(("release-column", count)) {
                app.assert_between(("release-column", count), end, details);
                end = app.bounds(("release-column", count)).right();
                count += 1;
            }
            assert!(count >= 2, "only {count} columns");
            // The name needs a part of the space.
            let name = app.bounds(("release-column", 0_usize)).size.width;
            assert!(name >= px(120.), "the names have {name:?}");
        }
    }
}

#[gpui_kit::test]
fn the_smallest_window_shows_the_tools_of_a_list(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.resize(MIN_WINDOW_SIZE);
    app.open("staging");
    for kind in ["Pod", "Deployment", "Service", "Node"] {
        app.model(|model, cx| model.show(Destination::Kind(resource(kind)), cx));
        app.press("home");
        app.settle();
        let details = app.bounds("details-panel").left();
        for id in ["failing", "waiting", "working", "wide-columns"] {
            if app.has(id) {
                app.assert_between(id, px(0.), details);
            }
        }
        app.assert_between("search-objects", px(0.), details);
        let search = app.bounds("search-objects").size.width;
        assert!(search >= px(120.), "{kind}: the search has {search:?}");
    }
}

#[gpui_kit::test]
fn new_details_have_their_usual_width(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    for (key, details, close, usual) in [
        ("cmd-2", "details-panel", "close-details", px(460.)),
        ("cmd-6", "release-details", "close-release", px(520.)),
    ] {
        for (size, expected) in [
            (size(px(1_440.), px(900.)), usual),
            (MIN_WINDOW_SIZE, px(460.)),
        ] {
            app.resize(size);
            app.press(key);
            app.press("home");
            app.press("enter");
            app.settle();
            app.assert_width(details, expected);
            app.click(close);
        }
    }
}

#[gpui_kit::test]
fn wide_details_become_narrower_with_the_window(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    for (key, details, close) in [
        ("cmd-2", "details-panel", "close-details"),
        ("cmd-6", "release-details", "close-release"),
    ] {
        app.resize(size(px(1_440.), px(900.)));
        app.press(key);
        app.press("home");
        app.settle();
        let before = app.bounds(details).size.width;
        app.widen_details(details);
        let after = app.bounds(details).size.width;
        assert!(after > before, "{after:?}");
        app.resize(MIN_WINDOW_SIZE);
        app.assert_between(close, px(0.), MIN_WINDOW_SIZE.width);
    }
}

#[gpui_kit::test]
fn a_high_dock_becomes_lower_with_the_window(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let deployment = app.object("Deployment", "web");
    app.show_tab(deployment, DetailTab::Logs);
    app.click("keep-log");
    app.settle();
    let before = app.bounds("dock");
    app.drag(
        point(before.center().x, before.top()),
        point(before.center().x, px(60.)),
    );
    assert!(app.bounds("dock").top() < before.top());
    app.resize(MIN_WINDOW_SIZE);
    let dock = app.bounds("dock");
    assert!(dock.bottom() <= MIN_WINDOW_SIZE.height, "{dock:?}");
}
