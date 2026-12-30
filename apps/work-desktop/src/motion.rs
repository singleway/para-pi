//! Desktop motion is local to each visible control. Never delay actions or layout.
use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use super::settings::Preferences;
use crate::theme::Palette;
use gpui::{
    Animation, AnimationExt, AnyElement, App, ElementId, IntoElement, RenderOnce, Window, div,
    prelude::*, px,
};

#[derive(Clone, Copy, Default)]
pub(super) struct Motion {
    pub fast: Duration,
    pub normal: Duration,
    pub press: Duration,
}

impl Motion {
    pub fn current(preferences: &Preferences) -> Self {
        Self::resolve(preferences, crate::background::reduce_motion())
    }

    fn resolve(preferences: &Preferences, reduced: bool) -> Self {
        if !preferences.animations || reduced {
            return Self::default();
        }
        let timing = preferences.theme_definition().effective_design().motion;
        Self {
            fast: Duration::from_millis(timing.fast.into()),
            normal: Duration::from_millis(timing.normal.into()),
            press: Duration::from_millis(timing.press.into()),
        }
    }

    pub fn enabled(self) -> bool {
        !self.normal.is_zero()
    }

    pub fn appear<E: Styled + IntoElement + 'static>(
        self,
        id: &'static str,
        content: E,
    ) -> AnyElement {
        if self.fast.is_zero() {
            return content.into_any_element();
        }
        content
            .with_animation(id, Animation::new(self.fast), |item, t| {
                item.opacity(ease(t))
            })
            .into_any_element()
    }
}

fn ease(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}

// Retarget from the current position on fast reversals. New controls are drawn
// in their final state, including when the user re-enables motion.
#[derive(Clone, Copy)]
struct Transition {
    from: f32,
    target: f32,
    start: Instant,
}

impl Transition {
    fn settled(target: f32, now: Instant) -> Self {
        Self {
            from: target,
            target,
            start: now,
        }
    }

    fn sample(&mut self, target: f32, duration: Duration, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.start);
        let value = if elapsed >= duration || self.from == self.target {
            self.target
        } else {
            self.from
                + (self.target - self.from) * ease(elapsed.as_secs_f32() / duration.as_secs_f32())
        };
        if duration.is_zero() {
            *self = Self::settled(target, now);
            return target;
        }
        if target != self.target {
            *self = Self {
                from: value,
                target,
                start: now,
            };
        }
        value
    }
}

pub(super) fn position(
    id: impl Into<ElementId>,
    target: f32,
    duration: Duration,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    if duration.is_zero() {
        return target;
    }
    let now = cx.background_executor().now();
    let state = window.use_keyed_state(id, cx, |_, _| Cell::new(Transition::settled(target, now)));
    let state = state.read(cx);
    let mut motion = state.get();
    let value = motion.sample(target, duration, now);
    state.set(motion);
    value
}

pub(super) fn slide(
    id: &'static str,
    target: f32,
    duration: Duration,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    let value = position(id, target, duration, window, cx);
    if value != target {
        window.request_animation_frame();
    }
    value
}

#[derive(IntoElement)]
pub(super) struct SwitchTrack {
    pub enabled: bool,
    pub palette: Palette,
    pub duration: Duration,
}

impl RenderOnce for SwitchTrack {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        const KNOB: f32 = 14.;
        const HEIGHT: f32 = 20.;
        const WIDTH: f32 = 34.;
        let t = slide(
            "switch-position",
            f32::from(self.enabled),
            self.duration,
            window,
            cx,
        );
        let p = self.palette;
        div()
            .flex()
            .items_center()
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .px(px(2.))
            .rounded_full()
            .border_1()
            .border_color(p.strong_line.blend(p.text.opacity(t)))
            .bg(p.hover.blend(p.text.opacity(t)))
            .child(
                div()
                    .ml(px((WIDTH - HEIGHT) * t))
                    .size(px(KNOB))
                    .rounded_full()
                    .bg(p.bg),
            )
    }
}

// Paint behind the real buttons so their hit targets and focus outlines never
// move. Measure in track coordinates so scrolling cannot move the selection.
pub(super) fn segment_track(
    id: ElementId,
    active: usize,
    duration: Duration,
    color: gpui::Hsla,
) -> gpui::Div {
    use gpui::{Bounds, Pixels, canvas, fill, point, size};
    use std::rc::Rc;
    let selection = Rc::new(Cell::new(None::<Bounds<Pixels>>));
    let paint = selection.clone();
    div()
        .relative()
        .child(
            canvas(
                |_, _, _| {},
                move |track, _, window, _| {
                    if let Some(mut bounds) = paint.get() {
                        bounds.origin += track.origin;
                        let radius = px(6.);
                        window.paint_shadows(
                            bounds,
                            gpui::Corners::all(radius),
                            &[gpui::BoxShadow {
                                color: gpui::black().opacity(0.14),
                                offset: point(px(0.), px(1.)),
                                blur_radius: px(3.),
                                spread_radius: px(0.),
                            }],
                        );
                        window.paint_quad(fill(bounds, color).corner_radii(radius));
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .on_children_prepainted(move |bounds, window, cx| {
            // The first child is the absolute canvas, followed by the options.
            let Some(item) = bounds.get(active + 1) else {
                return;
            };
            let origin = item.origin - bounds[0].origin;
            window.with_id(id.clone(), |window| {
                let x = slide("segment-x", origin.x.into(), duration, window, cx);
                let width = slide(
                    "segment-width",
                    item.size.width.into(),
                    duration,
                    window,
                    cx,
                );
                selection.set(Some(Bounds::new(
                    point(px(x), origin.y),
                    size(px(width), item.size.height),
                )));
            });
        })
}

#[derive(IntoElement)]
pub(super) struct Disclosure {
    pub open: bool,
    pub duration: Duration,
    pub color: gpui::Hsla,
}

impl RenderOnce for Disclosure {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = slide(
            "disclosure-angle",
            f32::from(self.open),
            self.duration,
            window,
            cx,
        );
        crate::icons::icon("chevron-right", 12., self.color).with_transformation(
            gpui::Transformation::rotate(gpui::radians(std::f32::consts::FRAC_PI_2 * t)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_actions_fade_continuously_on_quick_hover_changes() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut transition = Transition::settled(0., start);
        let mut opacity = |visible: bool, now| {
            transition.sample(f32::from(visible), Duration::from_millis(100), now)
        };
        assert_eq!(opacity(false, start), 0.0);
        assert_eq!(opacity(true, start), 0.0);
        let halfway = opacity(true, at(60));
        assert!(halfway > 0.0 && halfway < 1.0);
        assert_eq!(opacity(false, at(60)), halfway);
        let fading = opacity(false, at(90));
        assert!(fading > 0.0 && fading < halfway);
        assert_eq!(opacity(true, at(90)), fading);
        assert_eq!(opacity(true, at(240)), 1.0);
        assert_eq!(opacity(false, at(300)), 1.0);
        assert_eq!(opacity(false, at(400)), 0.0);
    }

    #[test]
    fn rapid_reversal_is_continuous_and_disabling_is_immediate() {
        let now = Instant::now();
        let duration = Duration::from_millis(140);
        let mut transition = Transition::settled(0., now);
        assert_eq!(transition.sample(1., duration, now), 0.);
        let halfway = now + duration / 2;
        let value = transition.sample(1., duration, halfway);
        assert!(value > 0. && value < 1.);
        assert_eq!(transition.sample(0., duration, halfway), value);
        assert_eq!(transition.sample(0., duration, halfway + duration), 0.);
        assert_eq!(
            transition.sample(1., Duration::ZERO, halfway + duration),
            1.
        );
    }

    #[test]
    fn device_and_system_can_each_disable_motion() {
        let mut prefs = Preferences::default();
        assert!(Motion::resolve(&prefs, false).enabled());
        assert!(!Motion::resolve(&prefs, true).enabled());
        prefs.animations = false;
        let disabled = Motion::resolve(&prefs, false);
        assert!(!disabled.enabled() && disabled.fast.is_zero() && disabled.press.is_zero());
    }
}
