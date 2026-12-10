//! Fly mode (ADR-0057): the view moves through the scene like a game camera. W, A, S and D (or
//! the arrow keys) move forwards, left, back and right, Q and E down and up, the pointer looks
//! around, the wheel sets the speed, Shift goes faster and Option/Alt slower. A click or Return
//! keeps the view where it is; Esc or a right click puts it back.

use glam::Vec3;

use crate::camera::OrbitCamera;
use crate::input::Controller;

/// Keys held while flying, as bits.
pub mod keys {
    pub const FORWARD: u8 = 1;
    pub const BACK: u8 = 2;
    pub const LEFT: u8 = 4;
    pub const RIGHT: u8 = 8;
    pub const DOWN: u8 = 16;
    pub const UP: u8 = 32;
    /// Shift: four times as fast.
    pub const FAST: u8 = 64;
    /// Option/Alt: a quarter as fast.
    pub const SLOW: u8 = 128;
    /// The keys that move.
    pub const MOVING: u8 = FORWARD | BACK | LEFT | RIGHT | DOWN | UP;
}

#[derive(Clone, Copy, Debug)]
pub struct Fly {
    /// The view before flying, for Esc.
    start: OrbitCamera,
    pub keys: u8,
    /// Scene units a second.
    pub speed: f32,
}

/// Radians a pixel of pointer movement turns the view.
const LOOK_SPEED: f32 = 0.004;
/// How much one wheel notch changes the speed.
const SPEED_STEP: f32 = 1.25;

impl Controller {
    /// Starts flying, from wherever the view is. Returns false while a drag or tool runs.
    pub fn start_fly(&mut self) -> bool {
        if self.fly.is_some() || !self.idle() {
            return false;
        }
        self.turn = None;
        self.leave_camera();
        self.fly = Some(Fly {
            start: self.camera,
            keys: 0,
            // A view's distance a second: slow close up, quick when far out.
            speed: self.camera.distance.clamp(0.05, 1e5),
        });
        true
    }

    pub fn flying(&self) -> bool {
        self.fly.is_some()
    }

    /// Whether flying keys are held, so the view needs frames to move.
    pub fn fly_moving(&self) -> bool {
        self.fly.is_some_and(|fly| fly.keys & keys::MOVING != 0)
    }

    /// A key of [`keys`] going down or up. Returns whether flying took it.
    pub fn fly_key(&mut self, key: u8, down: bool) -> bool {
        let Some(fly) = &mut self.fly else {
            return false;
        };
        if down {
            fly.keys |= key;
        } else {
            fly.keys &= !key;
        }
        true
    }

    /// Turns the view about the eye for the pointer moving `dx`, `dy` pixels, levelling it.
    pub fn fly_look(&mut self, dx: f32, dy: f32) -> bool {
        if self.fly.is_none() {
            return false;
        }
        let eye = self.camera.eye();
        let camera = &mut self.camera;
        camera.roll = 0.0;
        camera.yaw -= dx * LOOK_SPEED;
        // Not quite straight up or down, where turning left and right would spin.
        let limit = std::f32::consts::FRAC_PI_2 - 0.01;
        camera.pitch = (camera.pitch + dy * LOOK_SPEED).clamp(-limit, limit);
        camera.target = eye - (camera.eye() - camera.target);
        true
    }

    /// Moves the view by the keys held, for `seconds`. Returns whether it moved.
    pub fn fly_step(&mut self, seconds: f32) -> bool {
        let Some(fly) = self.fly else {
            return false;
        };
        let along = |plus: u8, minus: u8| {
            (fly.keys & plus != 0) as i32 as f32 - (fly.keys & minus != 0) as i32 as f32
        };
        let view = self.camera.view();
        let right = view.row(0).truncate();
        let forward = -view.row(2).truncate();
        let direction = forward * along(keys::FORWARD, keys::BACK)
            + right * along(keys::RIGHT, keys::LEFT)
            + Vec3::Y * along(keys::UP, keys::DOWN);
        if direction == Vec3::ZERO {
            return false;
        }
        let mut speed = fly.speed;
        if fly.keys & keys::FAST != 0 {
            speed *= 4.0;
        }
        if fly.keys & keys::SLOW != 0 {
            speed *= 0.25;
        }
        self.camera.target += direction.normalize() * speed * seconds;
        true
    }

    /// The wheel while flying: faster forwards, slower back.
    pub(crate) fn fly_wheel(&mut self, steps: f32) -> bool {
        let Some(fly) = &mut self.fly else {
            return false;
        };
        fly.speed = (fly.speed * SPEED_STEP.powf(steps)).clamp(1e-3, 1e6);
        true
    }

    /// Stops flying, keeping the view (`keep`) or going back to where it started.
    pub fn end_fly(&mut self, keep: bool) -> bool {
        let Some(fly) = self.fly.take() else {
            return false;
        };
        if !keep {
            self.camera = fly.start;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level() -> Controller {
        let mut controller = Controller::default();
        controller.camera.yaw = 0.0;
        controller.camera.pitch = 0.0;
        controller
    }

    #[test]
    fn keys_move_the_view_and_the_pointer_turns_it_about_the_eye() {
        let mut controller = level();
        assert!(
            !controller.fly_key(keys::FORWARD, true),
            "only while flying"
        );
        assert!(controller.start_fly());
        assert!(!controller.start_fly());
        let speed = controller.fly.unwrap().speed;
        let eye = controller.camera.eye();

        // W for a second: a second's speed along the view (-Z from the front).
        controller.fly_key(keys::FORWARD, true);
        assert!(controller.fly_moving());
        assert!(controller.fly_step(1.0));
        let moved = controller.camera.eye() - eye;
        assert!(
            moved.distance(Vec3::new(0.0, 0.0, -speed)) < 1e-4,
            "{moved}"
        );
        // With D and E too, diagonally; Shift four times as fast.
        controller.fly_key(keys::RIGHT, true);
        controller.fly_key(keys::UP, true);
        controller.fly_key(keys::FAST, true);
        let eye = controller.camera.eye();
        controller.fly_step(0.5);
        let moved = controller.camera.eye() - eye;
        assert!((moved.length() - speed * 2.0).abs() < 1e-3);
        assert!(moved.x > 0.0 && moved.y > 0.0 && moved.z < 0.0, "{moved}");
        controller.fly_key(keys::MOVING, false);
        assert!(!controller.fly_moving() && !controller.fly_step(1.0));

        // The pointer right looks right (towards +X), up looks up; the eye stays.
        let eye = controller.camera.eye();
        assert!(controller.fly_look(100.0, -50.0));
        assert!(controller.camera.eye().distance(eye) < 1e-4);
        let forward = (controller.camera.target - eye).normalize();
        assert!(forward.x > 0.1 && forward.y > 0.1, "{forward}");

        // The wheel: faster.
        assert!(controller.fly_wheel(1.0));
        assert!(controller.fly.unwrap().speed > speed);
    }

    #[test]
    fn esc_puts_the_view_back_and_a_click_keeps_it() {
        let mut controller = level();
        let before = controller.camera;
        controller.start_fly();
        controller.fly_key(keys::BACK, true);
        controller.fly_step(1.0);
        controller.fly_look(30.0, 0.0);
        assert!(controller.end_fly(false));
        assert_eq!(controller.camera, before);
        assert!(!controller.flying());

        controller.start_fly();
        controller.fly_key(keys::BACK, true);
        controller.fly_step(1.0);
        assert!(controller.end_fly(true));
        assert_ne!(controller.camera, before);
        assert!(!controller.end_fly(true));
    }
}
