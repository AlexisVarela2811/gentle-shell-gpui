//! Draws a theme's [`Stage`] on a thread of its own, at the pace the person
//! chose, and puts each frame on the screen: straight into a layer under
//! the window's contents where the system has one ([`Layer`]), so the window
//! isn't drawn again, or as an image the window paints.
//!
//! A theme's scene ([`super::scene`]) runs apart from it, on its own thread
//! and at its own pace; both read one [`Clock`], so what a scene draws on
//! the picture stays on it.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::RenderImage;

use super::gpu::{Look, Moment, Shown, Stage, StageSetup};
use super::model::{Camera, image_rect};
use super::scene::{AppState, Pace, pace};
use crate::platform::underlay::Layer;

/// The most of the GPU's time the frames take: slower ones, already drawn
/// as small as they go, are drawn less often.
pub(super) const GPU_SHARE: f64 = 0.4;
/// How fast the layers follow the pointer: this much of the way in a second
/// is all but there.
const POINTER_EASE: f32 = 4.;
/// How often a covered window is looked at again.
const COVERED: Duration = Duration::from_millis(500);
/// The longest step scene time takes between two frames: after a stall the
/// motion goes on from where it was.
const STEP: Duration = Duration::from_millis(250);
/// The moment a still picture shows.
pub(super) const STILL_AT: f64 = 20.;
/// Failed frames in a row before the GPU is given up.
const MAX_FAILURES: u32 = 3;

/// Scene time, as the last frame left it.
pub struct Clock(Mutex<Reading>);

struct Reading {
    time: f64,
    at: Instant,
    rate: f64,
    /// The runner that said so ([`Shared::number`]).
    by: u64,
}

impl Default for Clock {
    fn default() -> Self {
        Self(Mutex::new(Reading {
            time: STILL_AT,
            at: Instant::now(),
            rate: 0.,
            by: 0,
        }))
    }
}

impl Clock {
    /// Scene time is `time` now and runs at `rate` (0 holds it), says runner
    /// `by`. Once a later one spoke, one that is about to end isn't heard.
    fn set(&self, by: u64, time: f64, rate: f64) {
        let mut reading = self.0.lock().unwrap();
        if by >= reading.by {
            *reading = Reading {
                time,
                at: Instant::now(),
                rate,
                by,
            };
        }
    }

    pub fn now(&self) -> f64 {
        let reading = self.0.lock().unwrap();
        reading.time + reading.at.elapsed().min(STEP).as_secs_f64() * reading.rate
    }
}

/// Where the pointer is, -1 to 1 from the window's middle. The window
/// writes it without drawing anything.
pub type Pointer = Arc<Mutex<(f32, f32)>>;

/// What the window wants shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wish {
    /// The window in logical pixels.
    pub size: (f32, f32),
    pub moving: bool,
    pub pace: Pace,
    pub look: Look,
    pub app: AppState,
}

impl Wish {
    /// Whether a still frame drawn for `other` shows this too.
    fn same_picture(&self, other: &Wish) -> bool {
        (self.size, self.look, self.app) == (other.size, other.look, other.app)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Nothing is shown yet.
    Starting,
    Showing,
    /// This machine's GPU can't draw it.
    Failed,
}

pub struct RunnerSetup {
    /// The theme's name, for reporting a failure.
    pub theme: String,
    pub stage: StageSetup,
    /// Where frames go, instead of an image for the window to paint.
    pub layer: Option<Layer>,
    /// The size of the theme's picture and the camera over it.
    pub picture: Option<((f32, f32), Option<Camera>)>,
    /// Seconds of scene time per second.
    pub speed: f32,
    pub pointer: Pointer,
    /// The clock of the stage it takes over from, to go on from its time.
    pub clock: Option<Arc<Clock>>,
}

struct Shared {
    /// Later runners have higher ones.
    number: u64,
    wish: Mutex<Wish>,
    status: AtomicU8,
    stop: AtomicBool,
    clock: Arc<Clock>,
    /// The newest image, and whether the window has yet to paint it.
    image: Mutex<(Option<Arc<RenderImage>>, bool)>,
}

/// A running stage. Dropping it ends its thread.
pub struct Runner {
    shared: Arc<Shared>,
    thread: Option<std::thread::Thread>,
    /// There is something new for the window: an image or the status.
    ready: async_channel::Receiver<()>,
}

impl Runner {
    pub fn start(setup: RunnerSetup, wish: Wish) -> Self {
        static STARTED: AtomicU64 = AtomicU64::new(1);
        let shared = Arc::new(Shared {
            number: STARTED.fetch_add(1, Ordering::Relaxed),
            wish: Mutex::new(wish),
            status: AtomicU8::new(Status::Starting as u8),
            stop: AtomicBool::new(false),
            clock: setup.clock.clone().unwrap_or_default(),
            image: Mutex::default(),
        });
        let (tell, ready) = async_channel::bounded(1);
        let worker = shared.clone();
        let theme = setup.theme.clone();
        let spawned = std::thread::Builder::new()
            .name("theme-stage".into())
            .spawn(move || {
                crate::platform::power::background_thread();
                if let Err(err) = run(&worker, &setup, &tell) {
                    super::report(&setup.theme, super::Part::Stage, Some(err));
                    worker.say(Status::Failed, &tell);
                }
            });
        let thread = match spawned {
            Ok(handle) => Some(handle.thread().clone()),
            Err(err) => {
                super::report(&theme, super::Part::Stage, Some(err.to_string()));
                shared.status.store(Status::Failed as u8, Ordering::Relaxed);
                None
            }
        };
        Self {
            shared,
            thread,
            ready,
        }
    }

    fn wake(&self) {
        if let Some(thread) = &self.thread {
            thread.unpark();
        }
    }

    pub fn wish(&self, wish: Wish) {
        let mut now = self.shared.wish.lock().unwrap();
        if *now != wish {
            *now = wish;
            drop(now);
            self.wake();
        }
    }

    pub fn status(&self) -> Status {
        match self.shared.status.load(Ordering::Relaxed) {
            0 => Status::Starting,
            1 => Status::Showing,
            _ => Status::Failed,
        }
    }

    pub fn clock(&self) -> Arc<Clock> {
        self.shared.clock.clone()
    }

    /// The newest image, for a window that paints them itself. The next
    /// one is drawn once this one was asked for.
    pub fn image(&self) -> Option<Arc<RenderImage>> {
        let mut image = self.shared.image.lock().unwrap();
        if std::mem::take(&mut image.1) {
            self.wake();
        }
        image.0.clone()
    }

    /// An image waits for the window to paint it.
    pub fn waiting(&self) -> bool {
        self.shared.image.lock().unwrap().1
    }

    pub fn ready(&self) -> async_channel::Receiver<()> {
        self.ready.clone()
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.wake();
    }
}

impl Shared {
    fn say(&self, status: Status, tell: &async_channel::Sender<()>) {
        if self.status.swap(status as u8, Ordering::Relaxed) != status as u8 {
            let _ = tell.try_send(());
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

fn run(
    shared: &Shared,
    setup: &RunnerSetup,
    tell: &async_channel::Sender<()>,
) -> Result<(), String> {
    let (mut stage, notes) = Stage::new(&setup.stage, setup.layer.as_ref())?;
    super::note_layers(&setup.theme, &notes);
    let mut failures = 0;
    let mut drawn: Option<Wish> = None;
    let mut time = setup.clock.as_ref().map_or(0., |clock| clock.now());
    let mut pointer = (0f32, 0f32);
    let mut last = Instant::now();
    // A running average of this thread's own work on a frame.
    let mut cost = Duration::ZERO;
    while !shared.stopped() {
        let started = Instant::now();
        let wish = *shared.wish.lock().unwrap();
        let (width, height) = wish.size;
        // Held still: one frame, until what it shows changes.
        let done = !wish.moving && drawn.is_some_and(|drawn| drawn.same_picture(&wish));
        if width < 1. || height < 1. || done {
            shared.clock.set(shared.number, time, 0.);
            stage.rest();
            std::thread::park();
            // Scene time doesn't run while it rests.
            last = Instant::now();
            continue;
        }
        let elapsed = last.elapsed().min(STEP);
        last = started;
        if wish.moving {
            time += elapsed.as_secs_f64() * f64::from(setup.speed);
            let to = *setup.pointer.lock().unwrap();
            let step = 1. - (-POINTER_EASE * elapsed.as_secs_f32()).exp();
            pointer.0 += (to.0 - pointer.0) * step;
            pointer.1 += (to.1 - pointer.1) * step;
        } else if drawn.is_none() && setup.clock.is_none() {
            // A moment into it, not its empty start.
            time = STILL_AT;
        }
        let rate = if wish.moving { setup.speed } else { 0. };
        shared.clock.set(shared.number, time, f64::from(rate));
        let moment = Moment {
            size: wish.size,
            time,
            picture: setup
                .picture
                .map(|(natural, camera)| image_rect(wish.size, natural, camera.as_ref(), time)),
            pointer,
            app: wish.app,
            look: wish.look,
        };
        let waited = match stage.show(&moment) {
            Ok((Shown::Covered, _)) => {
                // Nobody sees the window: wait, without scene time running.
                stage.rest();
                std::thread::park_timeout(COVERED);
                last = Instant::now();
                continue;
            }
            Ok((shown, waited)) => {
                failures = 0;
                if drawn.is_none() {
                    super::report(&setup.theme, super::Part::Stage, None);
                }
                drawn = Some(wish);
                if let Shown::Pixels(image) = shown {
                    *shared.image.lock().unwrap() = (Some(image), true);
                    let _ = tell.try_send(());
                }
                shared.say(Status::Showing, tell);
                waited
            }
            // The GPU may only have been reset: start over with what it is
            // now, a few times.
            Err(err) => {
                failures += 1;
                if failures >= MAX_FAILURES {
                    return Err(err);
                }
                stage = Stage::new(&setup.stage, setup.layer.as_ref())?.0;
                continue;
            }
        };
        // Waiting for the GPU isn't work of this thread's.
        let spent = started.elapsed().saturating_sub(waited);
        cost = if cost.is_zero() {
            spent
        } else {
            (cost * 7 + spent) / 8
        };
        let on_gpu = Pace {
            share: GPU_SHARE,
            ..wish.pace
        };
        let interval = pace(cost, wish.pace).max(pace(stage.settle(wish.pace.period), on_gpu));
        // Until the next frame is due, or something else is to be shown...
        let due = started + interval;
        let same = |shared: &Shared| {
            let now = *shared.wish.lock().unwrap();
            now.moving == wish.moving && now.size == wish.size && now.look == wish.look
        };
        while let Some(rest) = due.checked_duration_since(Instant::now())
            && !shared.stopped()
            && wish.moving
            && same(shared)
        {
            std::thread::park_timeout(rest);
        }
        // ...and until the window painted this one, where it does that
        // itself: a frame nobody sees is wasted work.
        while !shared.stopped() && wish.moving && same(shared) && shared.image.lock().unwrap().1 {
            std::thread::park();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_runs_between_frames_but_never_far_past_the_last() {
        let clock = Clock::default();
        assert_eq!(clock.now(), STILL_AT);
        clock.set(1, 5., 2.);
        std::thread::sleep(Duration::from_millis(20));
        let soon = clock.now();
        assert!((5.04..5.5).contains(&soon), "{soon}");
        // A frame that never came: time waits a quarter second on, not more.
        clock.0.lock().unwrap().at -= Duration::from_secs(9);
        assert_eq!(clock.now(), 5.5);
        clock.set(2, 7., 0.);
        assert_eq!(clock.now(), 7.);
        // The one that was replaced has no say any more.
        clock.set(1, 90., 1.);
        assert_eq!(clock.now(), 7.);
    }

    /// A runner whose window paints its images itself, or `None` on a
    /// machine without a GPU, where it says so.
    fn painted(moving: bool) -> Option<Runner> {
        painted_from(moving, None)
    }

    fn painted_from(moving: bool, clock: Option<Arc<Clock>>) -> Option<Runner> {
        let theme = crate::shared::themes::example_theme_texts()
            .iter()
            .filter_map(|text| {
                let source = crate::shared::themes::Source::App;
                crate::shared::themes::parse_pi_theme(text, source, None)
            })
            .find(|theme| theme.name == "Boreal")
            .unwrap();
        let backdrop = theme.background.as_ref().unwrap();
        let runner = Runner::start(
            RunnerSetup {
                theme: theme.name.clone(),
                stage: backdrop.stage(&theme, true, 0.).unwrap(),
                layer: None,
                picture: None,
                speed: 1.,
                pointer: Pointer::default(),
                clock,
            },
            wish(moving, 160.),
        );
        // The first word is that it shows, or that it can't.
        wait_for("the first frame", || runner.status() != Status::Starting);
        (runner.status() == Status::Showing).then_some(runner)
    }

    fn wish(moving: bool, width: f32) -> Wish {
        Wish {
            size: (width, 100.),
            moving,
            pace: Pace {
                period: Duration::from_millis(5),
                share: 1.,
            },
            look: Look::default(),
            app: AppState::default(),
        }
    }

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let since = Instant::now();
        while !done() {
            assert!(since.elapsed() < Duration::from_secs(20), "no {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_window_that_paints_gets_one_picture_at_a_time() {
        let Some(runner) = painted(true) else { return };
        wait_for("picture", || runner.waiting());
        assert!(runner.ready().try_recv().is_ok(), "the window is told");
        // Until the window asks for it, no other is drawn.
        let held = runner.shared.image.lock().unwrap().0.clone().unwrap();
        std::thread::sleep(Duration::from_millis(80));
        let first = runner.image().unwrap();
        assert_eq!(first.id, held.id);
        wait_for("next picture", || runner.waiting());
        let next = runner.image().unwrap();
        assert_ne!(next.id, first.id);
        assert_ne!(next.as_bytes(0), first.as_bytes(0), "it moves");
    }

    #[test]
    fn a_stage_that_takes_over_goes_on_from_the_time_it_was() {
        let clock = Arc::new(Clock::default());
        clock.set(0, 300., 0.);
        // Moving or held still, and on the one clock whoever draws over it has.
        for moving in [true, false] {
            let Some(runner) = painted_from(moving, Some(clock.clone())) else {
                return;
            };
            assert!(Arc::ptr_eq(&runner.clock(), &clock));
            assert!((300. ..330.).contains(&clock.now()), "{}", clock.now());
        }
    }

    #[test]
    fn a_still_window_gets_one_picture_until_it_changes() {
        let Some(runner) = painted(false) else { return };
        wait_for("picture", || runner.waiting());
        let first = runner.image().unwrap();
        std::thread::sleep(Duration::from_millis(80));
        assert!(!runner.waiting(), "nothing new to show");
        assert_eq!(runner.image().unwrap().id, first.id);
        // A new size is drawn once, and at that size.
        runner.wish(wish(false, 240.));
        wait_for("picture of the new size", || runner.waiting());
        assert_eq!(runner.image().unwrap().size(0).width.0, 240);
    }
}
