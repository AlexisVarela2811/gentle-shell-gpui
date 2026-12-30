//! The rose that greets: Gentle Shell's rose seen from above, in dots, opening
//! over the theme's background and under the content (`backdrop::Shell`). It
//! dims and rests, still, until someone closes it. Its shape and its times
//! are `gentle_core::rose`'s. With nothing to move it is at rest from the
//! start, and goes at once.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gentle_core::contrast::Rgb;
use gentle_core::rose::{self, CLOSES, Dot, Moment, OPENS};
use gpui_kit::*;

use crate::shared::backdrop::{self, Motion};
use crate::shared::{themes, ui};

/// The rose in view, if there is one.
struct InView(Option<Bloom>);

impl Global for InView {}

#[derive(Clone, Copy)]
struct Bloom {
    since: Instant,
    /// There was nothing to move when it greeted.
    still: bool,
    /// When it began to close, and from where.
    closing: Option<(Instant, Moment)>,
}

fn bloom(cx: &App) -> Option<Bloom> {
    cx.try_global::<InView>()?.0
}

fn since(at: Instant, cx: &App) -> Duration {
    cx.background_executor().now().saturating_duration_since(at)
}

/// Whether nothing moves: reduced motion, Scene motion Still or power saving.
pub fn still(cx: &App) -> bool {
    cx.reduce_motion() || backdrop::motion_now(cx) == Motion::Still
}

/// Open the rose, unless there is one. One that closes gives way.
pub fn greet(cx: &mut App) {
    show(still(cx), cx);
}

/// The same, open and at rest from the start: it greeted before.
pub fn at_rest(cx: &mut App) {
    show(true, cx);
}

fn show(still: bool, cx: &mut App) {
    if bloom(cx).is_some_and(|bloom| bloom.closing.is_none()) {
        return;
    }
    let bloom = Bloom {
        since: cx.background_executor().now(),
        still,
        closing: None,
    };
    cx.set_global(InView(Some(bloom)));
}

/// Close the rose and let go of it.
pub fn close(cx: &mut App) {
    let Some(bloom) = bloom(cx).filter(|bloom| bloom.closing.is_none()) else {
        return;
    };
    if still(cx) {
        cx.set_global(InView(None));
        return;
    }
    let began = cx.background_executor().now();
    let closing = Some((began, bloom.moment(cx).0));
    cx.set_global(InView(Some(Bloom { closing, ..bloom })));
    // By the clock: a window nobody sees paints no frames.
    cx.spawn(async move |cx| {
        cx.background_executor().timer(CLOSES).await;
        cx.update(|cx| {
            // Not one that came meanwhile.
            let closing = self::bloom(cx).and_then(|bloom| bloom.closing);
            if closing.is_some_and(|(at, _)| at == began) {
                cx.set_global(InView(None));
            }
        });
    })
    .detach();
}

/// Whether there is a rose: opening, at rest or closing.
#[cfg(test)]
pub fn is_in_view(cx: &App) -> bool {
    bloom(cx).is_some()
}

/// How long ago the rose began to open, by the executor's clock: at least all
/// it takes for one that was at rest from the start.
pub fn opened_for(cx: &App) -> Option<Duration> {
    let bloom = bloom(cx)?;
    let long = since(bloom.since, cx);
    Some(if bloom.still { long.max(OPENS) } else { long })
}

impl Bloom {
    /// How it is now, and whether it moves.
    fn moment(self, cx: &App) -> (Moment, bool) {
        if let Some((at, from)) = self.closing {
            return (from.closing(since(at, cx)), true);
        }
        let rest = rest(cx);
        if self.still || still(cx) {
            return (Moment::resting(rest), false);
        }
        let elapsed = since(self.since, cx);
        (Moment::opening(elapsed, rest), elapsed < OPENS)
    }
}

/// How strong it rests with the active theme.
fn rest(cx: &App) -> f32 {
    let sky = backdrop::shown(cx).map_or(&[][..], |backdrop| &backdrop.sky);
    themes::palette(|palette| rest_over(palette, sky))
}

/// How strong it rests under the muted text of `palette`, over the window's
/// ground and each color of the theme's `sky`.
fn rest_over(palette: &ui::Palette, sky: &[u32]) -> f32 {
    let rgb = |color: Hsla| {
        let color = Rgba::from(color);
        Rgb([color.r, color.g, color.b].map(f64::from))
    };
    let mut grounds = vec![rgb(palette.window_bg)];
    grounds.extend(sky.iter().map(|&color| Rgb::hex(color)));
    rose::readable_rest(rgb(palette.muted), rgb(palette.accent), &grounds)
}

/// How strong [`veil`] is.
const VEIL: f64 = 0.8;

/// A soft patch of ground behind text over the rose, whatever the theme has
/// for a sky.
pub fn veil() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: ui::popover_bg().opacity(VEIL as f32),
        offset: point(px(0.), px(0.)),
        blur_radius: px(16.),
        spread_radius: px(6.),
        inset: false,
    }]
}

/// The rose's own view, so its frames paint nothing else.
pub struct Rose {
    /// The last dots, and how open and in what size they are: a rose that
    /// doesn't move keeps them.
    dots: Rc<[Dot]>,
    of: (f32, Size<Pixels>),
}

impl Rose {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.observe_global::<InView>(|_, cx| cx.notify()).detach();
        Self {
            dots: Rc::new([]),
            of: Default::default(),
        }
    }
}

impl Render for Rose {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::shared::diagnostics::render("Rose");
        // One that closes when motion is turned off goes at once.
        let bloom = bloom(cx).filter(|bloom| bloom.closing.is_none() || !still(cx));
        let Some(bloom) = bloom else {
            *self = Self {
                dots: Rc::new([]),
                of: Default::default(),
            };
            return Empty.into_any_element();
        };
        let (Moment { open, glow }, moves) = bloom.moment(cx);
        if moves {
            ui::request_animation_frame(window);
        }
        let size = window.viewport_size();
        if self.of != (open, size) {
            self.dots = rose::dots(open, (size.width.into(), size.height.into())).into();
            self.of = (open, size);
        }
        let dots = self.dots.clone();
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| paint(&dots, glow, bounds.origin, window),
        )
        .size_full()
        .into_any_element()
    }
}

/// All in one layer: they don't touch, and sorting them would cost more than
/// painting them.
fn paint(dots: &[Dot], glow: f32, origin: Point<Pixels>, window: &mut Window) {
    let petal = ui::petal();
    window.paint_layer(|window| {
        for dot in dots {
            let corner = point(px(dot.x - dot.side / 2.), px(dot.y - dot.side / 2.));
            let square = Bounds::new(origin + corner, size(px(dot.side), px(dot.side)));
            window.paint_quad(fill(square, petal.opacity(glow * dot.tone)));
        }
    });
}

#[cfg(test)]
mod tests {
    // Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

    use gentle_core::contrast::{AA_TEXT, Rgb, ratio};
    use gentle_core::rose::{self, CLOSES, Dot, OPENS};
    use gpui_kit::{
        App, AppContext as _, Context, Entity, Hsla, IntoElement, Quad, Render, Rgba, Styled as _,
        TestAppContext, VisualTestContext, Window, div, px, size,
    };

    use super::{VEIL, at_rest, close, greet, is_in_view, opened_for, rest_over};
    use crate::shared::backdrop::{self, AppState, Motion, Shell};
    use crate::shared::themes::{self, Fonts, Glass, Themes};
    use crate::shared::ui;

    /// What the window has over the rose: says how many times it rendered.
    struct Content(Rc<Cell<usize>>);

    impl Render for Content {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0.set(self.0.get() + 1);
            div().size_full()
        }
    }

    /// A theme with no background: all that is painted is the rose.
    fn launch(cx: &mut App) {
        gpui_kit::init(cx);
        cx.set_global(Themes {
            catalog: themes::load_catalog(Vec::new(), Vec::new()),
            active: 0,
            glass: Glass::DEFAULT,
            interface_size: gentle_core::interface_size::DEFAULT,
            fonts: Fonts::default(),
        });
    }

    struct Home<'a> {
        cx: &'a mut VisualTestContext,
        shell: Entity<Shell>,
        content: Entity<Content>,
        #[cfg(not(windows))]
        rendered: Rc<Cell<usize>>,
    }

    impl<'a> Home<'a> {
        fn new(cx: &'a mut TestAppContext) -> Self {
            cx.update(launch);
            let rendered = Rc::new(Cell::new(0));
            let content = cx.new(|_| Content(rendered.clone()));
            let inside = content.clone();
            let (shell, cx) = cx.add_window_view(|_, cx| {
                Shell::new(inside, |_| AppState::default(), |_| false, cx)
            });
            cx.simulate_resize(size(px(1280.), px(820.)));
            cx.run_until_parked();
            Self {
                cx,
                shell,
                content,
                #[cfg(not(windows))]
                rendered,
            }
        }

        /// Paint the frame of `millis` later: how many frames were asked for.
        fn later(&mut self, millis: u64) -> usize {
            self.cx
                .executor()
                .advance_clock(Duration::from_millis(millis));
            let asked = self.cx.update(|window, cx| window.simulate_next_frame(cx));
            self.cx.run_until_parked();
            asked
        }

        fn quads(&mut self) -> Vec<Quad> {
            self.cx.update(|window, _| window.painted_quads())
        }

        /// The ones worked out last: the same ones while it is the same `Rc`.
        fn dots(&mut self) -> Rc<[Dot]> {
            self.shell
                .read_with(self.cx, |shell, cx| shell.rose().read(cx).dots.clone())
        }
    }

    #[gpui_kit::test]
    fn it_paints_nothing_and_asks_for_no_frames_until_it_greets(cx: &mut TestAppContext) {
        let mut home = Home::new(cx);
        assert!(!home.cx.update(|_, cx| is_in_view(cx)));
        assert_eq!(home.cx.update(|_, cx| opened_for(cx)), None);
        assert_eq!((home.later(100), home.quads().len()), (0, 0));
        // Nothing to close.
        home.cx.update(|_, cx| close(cx));
        assert_eq!((home.later(100), home.quads().len()), (0, 0));
    }

    #[gpui_kit::test]
    fn it_opens_and_rests_without_asking_for_frames(cx: &mut TestAppContext) {
        let mut home = Home::new(cx);
        home.cx.update(|_, cx| greet(cx));
        home.later(1000);
        let bud = home.quads().len();
        assert!(bud > 0);
        assert!(home.later(1000) > 0, "it moves");
        assert!(home.quads().len() > bud, "it opened");
        // Greeting again while there is one doesn't start it over.
        home.cx.update(|_, cx| greet(cx));
        let opened = home.cx.update(|_, cx| opened_for(cx));
        assert_eq!(opened, Some(Duration::from_secs(2)));
        home.later(1200);
        assert_eq!(home.later(1000), 0, "it rests");
        assert!(home.quads().len() > 5000);
        assert!(home.cx.update(|_, cx| is_in_view(cx)));
    }

    #[gpui_kit::test]
    fn at_rest_its_dots_are_worked_out_once_per_size(cx: &mut TestAppContext) {
        let mut home = Home::new(cx);
        home.cx.update(|_, cx| greet(cx));
        home.later(3200);
        home.later(100);
        let once = home.dots();
        assert!(!once.is_empty());
        // The content changes (a key), and the whole window is painted again.
        home.content.update(home.cx, |_, cx| cx.notify());
        home.cx.run_until_parked();
        home.cx.update(|window, _| window.refresh());
        home.cx.run_until_parked();
        assert!(Rc::ptr_eq(&home.dots(), &once));
        home.cx.simulate_resize(size(px(900.), px(600.)));
        home.cx.run_until_parked();
        assert!(!Rc::ptr_eq(&home.dots(), &once));
        assert!(!home.dots().is_empty());
    }

    /// On Windows the content renders with every frame (`backdrop::content`).
    #[cfg(not(windows))]
    #[gpui_kit::test]
    fn its_frames_do_not_render_the_content(cx: &mut TestAppContext) {
        let mut home = Home::new(cx);
        let before = home.rendered.get();
        home.cx.update(|_, cx| greet(cx));
        for _ in 0..10 {
            let last = home.dots();
            home.later(100);
            assert!(!Rc::ptr_eq(&home.dots(), &last), "it moves");
        }
        assert_eq!(home.rendered.get(), before);
    }

    #[gpui_kit::test]
    fn it_closes_and_lets_go(cx: &mut TestAppContext) {
        let mut home = Home::new(cx);
        home.cx.update(|_, cx| greet(cx));
        home.later(3200);
        home.later(100);
        let whole = home.quads().len();
        home.cx.update(|_, cx| close(cx));
        home.later(600);
        let closing = home.quads().len();
        assert!(closing > 0 && closing < whole, "{closing} of {whole}");
        // Closing again doesn't start it over.
        home.cx.update(|_, cx| close(cx));
        home.later(50);
        assert_eq!(home.quads().len(), 0);
        assert!(!home.cx.update(|_, cx| is_in_view(cx)));
        assert_eq!(home.cx.update(|_, cx| opened_for(cx)), None);
        home.later(100);
        assert_eq!(home.later(100), 0);
    }

    #[gpui_kit::test]
    fn one_that_closes_goes_at_once_when_motion_is_turned_off(cx: &mut TestAppContext) {
        let calm: [fn(&mut App); 2] = [
            |cx| cx.set_reduce_motion(true),
            |cx| {
                cx.set_reduce_motion(false);
                backdrop::set_motion(Motion::Still, cx);
            },
        ];
        let mut home = Home::new(cx);
        for calm in calm {
            home.cx.update(|_, cx| {
                cx.set_reduce_motion(false);
                greet(cx);
            });
            home.later(3200);
            home.cx.update(|_, cx| close(cx));
            home.later(100);
            assert!(!home.quads().is_empty(), "closing");
            home.cx.update(|_, cx| calm(cx));
            home.later(100);
            assert_eq!(home.quads().len(), 0);
            assert_eq!(home.later(100), 0, "no frames");
            home.later(1000);
        }
    }

    /// One that greeted before comes back open and at rest, also while it
    /// closes, and the end of that takes nothing away.
    #[gpui_kit::test]
    fn it_comes_back_at_rest(cx: &mut TestAppContext) {
        let mut home = Home::new(cx);
        home.cx.update(|_, cx| greet(cx));
        home.later(4000);
        home.later(0);
        let whole = home.quads().len();
        home.cx.update(|_, cx| close(cx));
        home.later(300);
        home.cx.update(|_, cx| at_rest(cx));
        home.later(0);
        assert_eq!(home.quads().len(), whole);
        assert_eq!(home.cx.update(|_, cx| opened_for(cx)), Some(OPENS));
        home.later(1000);
        assert!(home.cx.update(|_, cx| is_in_view(cx)));
        assert_eq!(home.later(0), 0, "no frames");
        // One that closes gives way to a greeting too.
        home.cx.update(|_, cx| {
            close(cx);
            greet(cx);
            assert_eq!(opened_for(cx), Some(Duration::ZERO));
        });
    }

    /// Behind other windows no frame is painted: it goes by the clock.
    #[gpui_kit::test]
    fn it_lets_go_without_a_frame(cx: &mut TestAppContext) {
        cx.update(|cx| {
            launch(cx);
            greet(cx);
            close(cx);
            assert!(is_in_view(cx), "closing");
        });
        cx.executor().advance_clock(CLOSES);
        cx.run_until_parked();
        assert!(!cx.update(|cx| is_in_view(cx)));
    }

    #[gpui_kit::test]
    fn with_nothing_to_move_it_is_at_rest_and_goes_at_once(cx: &mut TestAppContext) {
        let mut home = Home::new(cx);
        let calm: [fn(&mut App); 2] = [
            |cx| cx.set_reduce_motion(true),
            |cx| {
                cx.set_reduce_motion(false);
                backdrop::set_motion(Motion::Still, cx);
            },
        ];
        for calm in calm {
            home.cx.update(|_, cx| {
                calm(cx);
                greet(cx);
            });
            assert_eq!(home.later(0), 0, "no frames");
            assert!(home.quads().len() > 5000, "whole from the start");
            let strongest = home
                .quads()
                .iter()
                .filter_map(|quad| quad.background.as_solid())
                .fold(0., |most: f32, color| most.max(color.a));
            assert!(strongest > 0. && strongest <= rose::REST, "{strongest}");
            home.cx.update(|_, cx| close(cx));
            assert!(!home.cx.update(|_, cx| is_in_view(cx)));
            home.later(0);
            assert_eq!(home.quads().len(), 0);
        }
    }

    #[test]
    fn the_text_of_every_theme_reads_over_its_resting_dots() {
        let rgb = |color: Hsla| {
            let color = Rgba::from(color);
            Rgb([color.r, color.g, color.b].map(f64::from))
        };
        for theme in themes::load_catalog(Vec::new(), Vec::new()) {
            let palette = ui::Palette::new(&theme, Glass::DEFAULT);
            let sky = theme.background.as_ref().map_or(&[][..], |b| &b.sky);
            let rest = rest_over(&palette, sky);
            let (text, dot) = (rgb(palette.muted), rgb(palette.accent));
            let window = rgb(palette.window_bg);
            let over = |ground: Rgb| ratio(text, dot.over(f64::from(rest), ground));
            assert!(over(window) >= AA_TEXT, "{}: {}", theme.name, over(window));
            for ground in sky.iter().map(|&sky| Rgb::hex(sky)) {
                let reads = ratio(text, ground) >= AA_TEXT;
                assert!(!reads || over(ground) >= AA_TEXT, "{}", theme.name);
            }
            assert!(rest > 0., "{}: it goes", theme.name);
            // The welcome's question is `fg`, with its veil.
            let question = rgb(palette.fg);
            let skies = sky.iter().map(|&sky| Rgb::hex(sky));
            for ground in skies.chain([window]) {
                let dotted = dot.over(f64::from(rest), ground);
                let reads = ratio(question, rgb(palette.popover).over(VEIL, dotted));
                assert!(reads >= AA_TEXT, "{}: {reads}", theme.name);
            }
        }
    }
}
