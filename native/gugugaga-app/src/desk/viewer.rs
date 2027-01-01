//! Looks at a picture by itself: larger, piece by piece, next to those around it, and to draw on it.

use base64::{engine::general_purpose::STANDARD, Engine};
use gugugaga_kit::element::*;
use gugugaga_kit::theme::Rgba;
use gugugaga_kit::thumb::{self, Thumb};
use serde_json::json;
use std::rc::Rc;

use super::draw::PICTURE;
use super::keys::Chord;
use super::parts::*;
use super::Desk;

/// No side is read with more points than this.
const FINEST: f64 = 2400.0;
/// Room around a picture that is shown as a whole.
const ACROSS: f64 = 64.0;
const ABOVE: f64 = 56.0;
const BELOW: f64 = 84.0;
const LARGEST: f64 = 16.0;

pub struct Viewer {
    /// The files one can go through.
    all: Vec<String>,
    at: usize,
    picture: Option<Rc<Thumb>>,
    /// How much larger than as a whole, and how far its middle is moved.
    zoom: f64,
    moved: (f64, f64),
    /// Where that was when somebody began to pull it.
    from: Option<(f64, f64)>,
    /// The chat what is drawn on it goes back to.
    pub chat: Option<String>,
}

/// How large a picture is as a whole in the room there is. It is not made larger than it is.
fn whole(size: (f64, f64), room: (f64, f64)) -> (f64, f64) {
    let share = (room.0 / size.0).min(room.1 / size.1).min(1.0);
    (size.0 * share, size.1 * share)
}

/// Keeps a picture that is larger than its room from being pulled out of it.
fn held(moved: (f64, f64), size: (f64, f64), room: (f64, f64)) -> (f64, f64) {
    let along = |at: f64, size: f64, room: f64| {
        let most = ((size - room) / 2.0).max(0.0);
        at.clamp(-most, most)
    };
    (
        along(moved.0, size.0, room.0),
        along(moved.1, size.1, room.1),
    )
}

pub fn is_picture(path: &str) -> bool {
    let end = path.rsplit('.').next().unwrap_or_default().to_lowercase();
    ["png", "jpg", "jpeg", "gif", "webp", "heic", "bmp", "tiff"].contains(&end.as_str())
}

impl Desk {
    /// Shows a picture among others.
    pub(in crate::desk) fn view_picture(
        &mut self,
        path: &str,
        all: Vec<String>,
        chat: Option<String>,
    ) {
        self.uncover();
        let mut all = all;
        if !all.iter().any(|it| it == path) {
            all = vec![path.to_owned()];
        }
        let at = all.iter().position(|it| it == path).unwrap_or(0);
        self.viewer = Some(Viewer {
            all,
            at,
            picture: None,
            zoom: 1.0,
            moved: (0.0, 0.0),
            from: None,
            chat,
        });
        self.read_viewed();
        self.window.clear_focus();
    }

    fn read_viewed(&mut self) {
        if let Some(own) = &mut self.viewer {
            let path = &own.all[own.at];
            own.picture = Thumb::open(path, FINEST);
            (own.zoom, own.moved) = (1.0, (0.0, 0.0));
        }
    }

    pub(super) fn close_viewer(&mut self) {
        if self.viewer.is_some() {
            self.uncover();
        }
    }

    fn viewer_room(&self) -> (f64, f64) {
        (
            (self.size.width - 2.0 * ACROSS).max(80.0),
            (self.size.height - ABOVE - BELOW).max(80.0),
        )
    }

    /// How large it is as a whole.
    fn viewed_size(&self) -> Option<(f64, f64)> {
        let picture = self.viewer.as_ref()?.picture.as_ref()?;
        Some(whole((picture.width, picture.height), self.viewer_room()))
    }

    fn step_viewer(&mut self, by: isize) {
        if let Some(own) = &mut self.viewer {
            let count = own.all.len() as isize;
            own.at = (own.at as isize + by).rem_euclid(count) as usize;
        }
        self.read_viewed();
    }

    /// Makes it larger or smaller, up to what it is as a whole.
    fn zoom_viewer(&mut self, times: f64) {
        let (Some(size), room) = (self.viewed_size(), self.viewer_room()) else {
            return;
        };
        if let Some(own) = &mut self.viewer {
            let before = own.zoom;
            own.zoom = (own.zoom * times).clamp(1.0, LARGEST);
            let share = own.zoom / before;
            let moved = (own.moved.0 * share, own.moved.1 * share);
            own.moved = held(moved, (size.0 * own.zoom, size.1 * own.zoom), room);
        }
    }

    fn move_viewer(&mut self, to: impl Fn(&Viewer) -> (f64, f64)) {
        let (Some(size), room) = (self.viewed_size(), self.viewer_room()) else {
            return;
        };
        if let Some(own) = &mut self.viewer {
            own.moved = held(to(own), (size.0 * own.zoom, size.1 * own.zoom), room);
        }
    }

    /// One pixel of the picture for each of the screen, or the whole of it again.
    fn turn_viewer(&mut self) {
        let size = self.viewed_size();
        let Some((own, size)) = self.viewer.as_ref().zip(size) else {
            return;
        };
        let full = own.picture.as_ref().map_or(1.0, |it| it.width / size.0);
        let times = if own.zoom > 1.01 {
            1.0 / own.zoom
        } else {
            full.max(2.0)
        };
        self.zoom_viewer(times);
    }

    /// The picture as the clipboard and the pencil take it.
    fn viewed_png(&self) -> Option<Vec<u8>> {
        let own = self.viewer.as_ref()?;
        let bytes = std::fs::read(&own.all[own.at]).ok()?;
        thumb::png(&bytes, FINEST * 2.0)
    }

    fn copy_viewed(&mut self) {
        let Some(png) = self.viewed_png() else {
            let said = self.say("这张图片读不出来", "This picture cannot be read");
            return self.complain(said);
        };
        let url = format!("data:image/png;base64,{}", STANDARD.encode(png));
        self.client.tell("clipboard:writeImage", json!(url));
        let said = self.say("图片已复制", "The picture was copied").to_owned();
        self.tell(said, None);
    }

    pub(in crate::desk) fn draw_on_viewed(&mut self) {
        let (Some(png), Some(size)) = (self.viewed_png(), self.viewed_size()) else {
            return;
        };
        let picture = self.viewer.as_ref().and_then(|it| it.picture.clone());
        if let Some(picture) = picture {
            self.begin_drawing(PICTURE, png, picture, size);
        }
    }

    /// A key while a picture is looked at.
    pub(super) fn view_by_key(&mut self, chord: &Chord) -> bool {
        if self.viewer.is_none() || self.dialog.is_some() || self.drawing_of(PICTURE).is_some() {
            return false;
        }
        let command = chord.command && !chord.option && !chord.control;
        match chord.key.as_str() {
            "ArrowLeft" if chord.is_plain() => super::enter(|desk| {
                if desk.viewer.as_ref().is_some_and(|it| it.zoom > 1.01) {
                    desk.move_viewer(|own| (own.moved.0 + 60.0, own.moved.1));
                } else {
                    desk.step_viewer(-1);
                }
            }),
            "ArrowRight" if chord.is_plain() => super::enter(|desk| {
                if desk.viewer.as_ref().is_some_and(|it| it.zoom > 1.01) {
                    desk.move_viewer(|own| (own.moved.0 - 60.0, own.moved.1));
                } else {
                    desk.step_viewer(1);
                }
            }),
            "ArrowUp" | "ArrowDown"
                if chord.is_plain()
                    || (chord.shift && !chord.command && !chord.option && !chord.control) =>
            {
                let delta = if chord.shift { 300.0 } else { 60.0 };
                let dy = if chord.key == "ArrowUp" {
                    delta
                } else {
                    -delta
                };
                super::enter(move |desk| desk.move_viewer(|own| (own.moved.0, own.moved.1 + dy)));
            }
            "Equal" | "NumpadAdd" if command => super::enter(|desk| desk.zoom_viewer(1.25)),
            "Minus" | "NumpadSubtract" if command => super::enter(|desk| desk.zoom_viewer(0.8)),
            "0" if command => super::enter(|desk| desk.zoom_viewer(0.0)),
            "C" if command => super::enter(Self::copy_viewed),
            "C" if chord.is_plain() => super::enter(Self::draw_on_viewed),
            "W" if command => super::enter(Self::close_viewer),
            _ => return false,
        }
        true
    }

    // ---- what it looks like ----

    pub(super) fn viewer_layer(&self) -> Option<Element> {
        let theme = &self.theme;
        let own = self.viewer.as_ref()?;
        let dark = Rgba::hex(0x0b0b0c).alpha(0.9);
        let close = on(Self::uncover);
        let layer = |inside: Vec<Element>| {
            // Children already have explicit insets. A stack would overwrite them,
            // stretching the toolbar over the center of the image.
            column(inside)
                .key("viewer")
                .fade_in()
                .name("viewer")
                .background(dark)
                .cover()
        };
        if let Some(drawing) = self.drawing_of(PICTURE) {
            let (wide, high) = self.viewed_size()?;
            let sheet = self.drawing_view(drawing, false).size(wide, high + 0.0);
            let shown = column([sheet])
                .align(Align::Center)
                .justify(Align::Center)
                .on_click(on(|_| {}));
            return Some(layer(vec![shown.cover()]));
        }
        let mut parts = Vec::new();
        match (&own.picture, self.viewed_size()) {
            (Some(picture), Some(size)) => {
                let (wide, high) = (size.0 * own.zoom, size.1 * own.zoom);
                let left = (self.size.width - wide) / 2.0 + own.moved.0;
                let top = ABOVE + (self.viewer_room().1 - high) / 2.0 + own.moved.1;
                let shown =
                    row(
                        [gugugaga_kit::element::thumb(Rc::clone(picture), wide, high)
                            .size(wide, high)],
                    )
                    .name("viewed picture")
                    .size(wide, high)
                    .place(Some(top), None, None, Some(left))
                    .on_click(hears(|desk: &mut Self, click: Click| {
                        if click.count > 1 {
                            desk.turn_viewer();
                        }
                    }))
                    .on_drag(hears(|desk: &mut Self, drag: Drag| {
                        let from = desk.viewer.as_ref().map(|it| it.from.unwrap_or(it.moved));
                        let Some(from) = from else { return };
                        desk.move_viewer(|_| (from.0 + drag.x, from.1 + drag.y));
                        if let Some(own) = &mut desk.viewer {
                            own.from = (!drag.ended).then_some(from);
                        }
                    }));
                parts.push(shown);
            }
            _ => {
                let said = self.say("这张图片读不出来", "This picture cannot be read");
                let told = column([
                    icon("photo", 28.0, Rgba::hex(0xffffff).alpha(0.6)),
                    words(said, 13.0, Rgba::hex(0xffffff).alpha(0.8)),
                ]);
                parts.push(
                    told.gap(10.0)
                        .align(Align::Center)
                        .justify(Align::Center)
                        .cover()
                        .lets_through(),
                );
            }
        }
        parts.push(self.viewer_head(own));
        parts.push(self.viewer_bar(own));
        let layer = layer(parts)
            .on_click(close)
            .on_scroll(hears(|desk: &mut Self, (x, y): (f64, f64)| {
                desk.move_viewer(|own| (own.moved.0 + x, own.moved.1 + y));
            }))
            .on_pinch(hears(|desk: &mut Self, by: f64| desk.zoom_viewer(1.0 + by)));
        let _ = theme;
        Some(layer)
    }

    fn viewer_head(&self, own: &Viewer) -> Element {
        let white = Rgba::hex(0xffffff);
        let path = &own.all[own.at];
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let hint = self.say("关闭 esc", "Close esc");
        let shut = self.viewer_button("xmark", hint, on(Self::uncover));
        row([
            words(name, 13.0, white.alpha(0.85)).medium().shrink(),
            space(),
            shut,
        ])
        .gap(10.0)
        .height(40.0)
        .pad(0.0, 14.0, 0.0, 84.0)
        .place(Some(6.0), Some(0.0), None, Some(0.0))
        .lets_through()
    }

    fn viewer_button(&self, sign: &str, hint: &str, act: Handler<Click>) -> Element {
        let white = Rgba::hex(0xffffff);
        row([icon(sign, 14.0, white.alpha(0.9))])
            .name(hint)
            .hint(hint)
            .justify(Align::Center)
            .size(30.0, 30.0)
            .radius(8.0)
            .hover(white.alpha(0.16))
            .on_click(act)
    }

    fn viewer_bar(&self, own: &Viewer) -> Element {
        let white = Rgba::hex(0xffffff);
        let quiet = white.alpha(0.75);
        let mut parts = Vec::new();
        if own.all.len() > 1 {
            let before = self.say("上一张 ←", "Previous ←");
            let act = on(|desk: &mut Self| desk.step_viewer(-1));
            parts.push(self.viewer_button("chevron.left", before, act));
            let count = format!("{} / {}", own.at + 1, own.all.len());
            parts.push(words(count, 12.5, quiet).name("which picture"));
            let after = self.say("下一张 →", "Next →");
            let act = on(|desk: &mut Self| desk.step_viewer(1));
            parts.push(self.viewer_button("chevron.right", after, act));
            parts.push(upright_line(white.alpha(0.2)).height(18.0));
        }
        let smaller = on(|desk: &mut Self| desk.zoom_viewer(0.8));
        let larger = on(|desk: &mut Self| desk.zoom_viewer(1.25));
        let hint = format!(
            "{} {}",
            self.say("缩小", "Smaller"),
            crate::desk::keys::shortcut("Mod+-")
        );
        parts.push(self.viewer_button("minus.magnifyingglass", &hint, smaller));
        let full = self.viewed_size().zip(own.picture.as_ref());
        let share = full.map_or(1.0, |(size, picture)| size.0 * own.zoom / picture.width);
        let shown = format!("{:.0}%", share * 100.0);
        let hint = self.say("看全图或原大小", "All of it, or its own size");
        parts.push(
            row([words(shown, 12.5, quiet)])
                .name("size of the picture")
                .hint(hint)
                .justify(Align::Center)
                .size(48.0, 30.0)
                .radius(8.0)
                .hover(white.alpha(0.16))
                .on_click(on(Self::turn_viewer)),
        );
        let hint = format!(
            "{} {}",
            self.say("放大", "Larger"),
            crate::desk::keys::shortcut("Mod+Equal")
        );
        parts.push(self.viewer_button("plus.magnifyingglass", &hint, larger));
        parts.push(upright_line(white.alpha(0.2)).height(18.0));
        let hint = self.say("在图上标注", "Draw on it");
        parts.push(self.viewer_button("pencil.tip.crop.circle", hint, on(Self::draw_on_viewed)));
        let hint = format!(
            "{} {}",
            self.say("复制图片", "Copy"),
            crate::desk::keys::shortcut("Mod+C")
        );
        parts.push(self.viewer_button("doc.on.doc", &hint, on(Self::copy_viewed)));
        let path = own.all[own.at].clone();
        let hint = self.reveal_in_files();
        let act = on(move |desk: &mut Self| {
            desk.client.tell("shell:openInFileManager", json!(path));
        });
        parts.push(self.viewer_button("folder", hint, act));
        let bar = row(parts)
            .name("viewer bar")
            .gap(4.0)
            .pad(5.0, 8.0, 5.0, 8.0)
            .radius(14.0)
            .background(Rgba::hex(0x26262a).alpha(0.95))
            .border(white.alpha(0.12))
            .on_click(on(|_| {}));
        row([bar])
            .justify(Align::Center)
            .place(None, Some(0.0), Some(22.0), Some(0.0))
            .lets_through()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_and_stays_in_sight() {
        assert_eq!(whole((400.0, 200.0), (800.0, 600.0)), (400.0, 200.0));
        assert_eq!(whole((1600.0, 200.0), (800.0, 600.0)), (800.0, 100.0));
        // What is smaller than its room stays in the middle.
        assert_eq!(
            held((90.0, 90.0), (400.0, 900.0), (800.0, 600.0)),
            (0.0, 90.0)
        );
        assert_eq!(
            held((0.0, -900.0), (400.0, 900.0), (800.0, 600.0)),
            (0.0, -150.0)
        );
        assert!(is_picture("/a/b.PNG") && !is_picture("/a/png"));
    }
}
