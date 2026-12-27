//! The sign-in page of the web console.

use crate::{Relay, shell};
use sagui::core::geometry::RoundedRect;
use sagui::core::render::PaintCx;
use sagui::prelude::*;

sagui_i18n::load! {
    en: "locales/sign_in/en.toml",
    pt_br: "locales/sign_in/pt-BR.toml",
}

/// The colours beside the form, the same in light and dark.
const DEEP: u32 = 0x1E1547;
const BRIGHT: u32 = 0x674ACD;

pub(crate) fn screen(relay: Relay) -> impl View {
    let name = signal(String::new());
    let password = signal(String::new());
    let remember = signal(false);
    // Made once, so that what is typed survives a change of the window's width.
    responsive(move |size| {
        // Whether there is room for the banner, and for the form without scrolling.
        let room = memo(move || size.with(|s| (s.width >= 900.0, s.height >= 620.0)));
        dyn_view(
            move || room.get(),
            move |&(wide, tall)| {
                let form = form(relay, name, password, remember, wide, tall);
                if wide {
                    row![banner().flex(1.1), form.flex(1.0)]
                        .align(Alignment::Stretch)
                        .boxed()
                } else {
                    form.boxed()
                }
            },
        )
    })
}

/// The side with the name of the thing.
fn banner() -> impl View {
    let t = translations();
    let words = col![
        row![
            shell::logo(),
            text(shell::APP).heading().color(Color::WHITE)
        ]
        .gap(12)
        .align(Alignment::Center),
        spacer(),
        text_block(t.promise)
            .font_size(34.0)
            .line_height(42.0)
            .bold()
            .color(Color::WHITE)
            .wrap(),
        text_block(t.promise_text)
            .font_size(16.0)
            .line_height(25.0)
            .color(Color::from_hex(0xD5CCF7))
            .wrap(),
    ]
    .gap(14)
    .stretch()
    .padding(48);
    stack![
        custom_paint(100.0, 100.0, paint_banner)
            .h_align(Alignment::Stretch)
            .v_align(Alignment::Stretch),
        words,
    ]
}

/// A slope of colour, and a pulse of bars as in the logo.
fn paint_banner(cx: &mut PaintCx<'_>, bounds: Rect) {
    let stop = |at: f32, color: Color| GradientStop::new(at, color);
    let slope = LinearGradient {
        start: Point::new(bounds.x0, bounds.y1),
        end: Point::new(bounds.x1, bounds.y0),
        stops: vec![
            stop(0.0, Color::from_hex(DEEP)),
            stop(1.0, Color::from_hex(BRIGHT)),
        ],
    };
    cx.fill_rect(bounds, Brush::LinearGradient(slope));
    const STEP: f64 = 26.0;
    let (middle, tallest) = (bounds.y0 + bounds.height() * 0.4, bounds.height() * 0.30);
    let count = (bounds.width() / STEP).ceil() as usize;
    for i in 0..count {
        let x = i as f64;
        // Three waves that never line up, so that it does not look like a pattern.
        let wave = (x * 0.55).sin() * 0.5 + (x * 0.23 + 1.0).sin() * 0.35 + (x * 1.31).sin() * 0.15;
        let half = tallest * (0.16 + 0.84 * wave.abs());
        let left = bounds.x0 + x * STEP + STEP * 0.3;
        let bar = Rect::new(left, middle - half, left + STEP * 0.4, middle + half);
        let strength = 10 + (34.0 * x / count.max(1) as f64) as u8;
        cx.fill_rounded_rect(
            RoundedRect::from_rect(bar, STEP * 0.2),
            Color::WHITE.with_alpha(strength),
        );
    }
}

fn form(
    relay: Relay,
    name: RwSignal<String>,
    password: RwSignal<String>,
    remember: RwSignal<bool>,
    wide: bool,
    tall: bool,
) -> impl View {
    let t = translations();
    let enter = task(move |(name, password, remember): (String, String, bool)| {
        relay.client().transport().sign_in(name, password, remember)
    })
    .on_success(move |()| relay.me_changed.update(|n| *n += 1));
    let why = move || enter.error().unwrap_or_default();
    let fields = form![
        text_input(name).label(t.name).validate(move |v| {
            (!v.trim().is_empty())
                .then_some(())
                .ok_or(translations().missing_name.get())
        }),
        password_input(password)
            .label(t.password)
            .validate(move |v| {
                (!v.is_empty())
                    .then_some(())
                    .ok_or(translations().missing_password.get())
            }),
        col![
            checkbox(t.remember, remember),
            text_block(t.remember_hint)
                .caption()
                .muted()
                .wrap()
                .padding(Insets::new(24.0, 0.0, 0.0, 0.0)),
        ]
        .gap(2)
        .stretch(),
        show(move || enter.error().is_some(), info_bar(why).danger()),
        submit_button(t.enter)
            .busy(move || enter.busy())
            .fill_width(),
    ]
    .on_submit(move || {
        enter.run((
            name.get_untracked(),
            password.get_untracked(),
            remember.get_untracked(),
        ))
    });
    let head = col![text(t.title).title(), text_block(t.subtitle).muted().wrap()].gap(4);
    let inside = if wide {
        col![head, fields]
    } else {
        // Without the banner the page still says what it belongs to.
        let mark = row![shell::logo(), text(shell::APP).heading()]
            .gap(12)
            .align(Alignment::Center);
        col![mark, head, fields]
    };
    let tools = row![spacer(), shell::language(relay), shell::theme_button(relay)]
        .gap(8)
        .align(Alignment::Center)
        .padding(16);
    let page = col![inside.gap(24).stretch().centered(360.0)]
        .stretch()
        .padding(Insets::uniform_xy(24.0, 24.0));
    let page = if tall {
        // A little above the middle, where the eye expects it.
        col![spacer().flex(2.0), page, spacer().flex(3.0)]
            .stretch()
            .boxed()
    } else {
        scroll_viewer(page).boxed()
    };
    dock![tools.dock_top(), page]
}
