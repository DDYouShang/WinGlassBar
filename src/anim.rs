use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// 2nd-order damped harmonic oscillator (same physics model as niri / Apple UIKit Spring).
#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub stiffness: f32,
    pub damping_ratio: f32,
}

impl Spring {
    pub fn new(initial: f32, stiffness: f32, damping_ratio: f32) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
            stiffness,
            damping_ratio,
        }
    }

    /// Snappy niri-style spring (crisp, fast settle ~140ms, minimal overshoot).
    pub fn snappy(initial: f32) -> Self {
        Self::new(initial, 780.0, 0.94)
    }

    /// Smooth critically-damped spring (zero overshoot, fast settle ~130ms).
    pub fn smooth(initial: f32) -> Self {
        Self::new(initial, 860.0, 0.98)
    }

    /// Fast hover highlight spring.
    pub fn hover(initial: f32) -> Self {
        Self::new(initial, 720.0, 1.0)
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    pub fn snap(&mut self, val: f32) {
        self.value = val;
        self.target = val;
        self.velocity = 0.0;
    }

    pub fn is_settled(&self, eps: f32) -> bool {
        (self.value - self.target).abs() <= eps && self.velocity.abs() <= eps * 12.0
    }

    /// Advance the spring by `dt` seconds using 2-substep semi-implicit Euler integration
    /// (unconditionally stable even at 60Hz and ultra-accurate at 144Hz/240Hz).
    /// Returns `true` if still animating.
    pub fn step(&mut self, dt: f32, eps: f32) -> bool {
        if self.is_settled(eps) {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }
        let dt = dt.clamp(0.001, 0.04);
        let sub_dt = dt * 0.5;
        let damping = 2.0 * self.damping_ratio * self.stiffness.sqrt();

        for _ in 0..2 {
            let force = -self.stiffness * (self.value - self.target) - damping * self.velocity;
            self.velocity += force * sub_dt;
            self.value += self.velocity * sub_dt;
        }

        if self.is_settled(eps) {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }
}

/// Monitor-VSync animation pacer backed by `DwmFlush()`.
/// Runs at the monitor's exact native refresh rate (60/120/144/165/240Hz) while active,
/// and sleeps on a `Condvar` (0.0% CPU) when idle.
pub struct VsyncPacer {
    active: Arc<(Mutex<bool>, Condvar)>,
    pending: Arc<AtomicBool>,
}

impl VsyncPacer {
    pub fn start(target_hwnd: HWND, msg_id: u32) -> Self {
        let active = Arc::new((Mutex::new(false), Condvar::new()));
        let pending = Arc::new(AtomicBool::new(false));
        let active_bg = active.clone();
        let pending_bg = pending.clone();
        let hwnd_raw = target_hwnd.0 as isize;

        thread::spawn(move || {
            let (lock, cvar) = &*active_bg;
            loop {
                {
                    let mut guard = lock.lock().unwrap();
                    while !*guard {
                        guard = cvar.wait(guard).unwrap();
                    }
                }
                unsafe {
                    if DwmFlush().is_err() {
                        thread::sleep(std::time::Duration::from_millis(8));
                    }
                }
                // Coalesce ticks so we never flood the UI message queue
                if !pending_bg.swap(true, Ordering::AcqRel) {
                    unsafe {
                        let _ = PostMessageW(
                            HWND(hwnd_raw as *mut _),
                            msg_id,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
        });

        Self { active, pending }
    }

    pub fn wake(&self) {
        let (lock, cvar) = &*self.active;
        if let Ok(mut g) = lock.lock() {
            if !*g {
                *g = true;
                cvar.notify_one();
            }
        }
    }

    pub fn sleep(&self) {
        let (lock, _) = &*self.active;
        if let Ok(mut g) = lock.lock() {
            *g = false;
        }
    }

    pub fn ack_tick(&self) {
        self.pending.store(false, Ordering::Release);
    }
}
