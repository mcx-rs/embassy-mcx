use core::{
    cell::{Cell, RefCell},
    u64,
};

use critical_section::CriticalSection;
use embassy_hal_internal::interrupt::InterruptExt;
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use embassy_time_driver::Driver;
use embassy_time_queue_utils::Queue;

use crate::interrupt;

struct AlarmState {
    timestamp: Cell<u64>,
}
unsafe impl Send for AlarmState {}
impl AlarmState {
    const fn new() -> Self {
        Self {
            timestamp: Cell::new(u64::MAX),
        }
    }
}

struct OsTimerDriver {
    alarms: Mutex<CriticalSectionRawMutex, AlarmState>,
    queue: Mutex<CriticalSectionRawMutex, RefCell<Queue>>,
}
impl OsTimerDriver {
    fn init(&'static self, cs: CriticalSection, priority: interrupt::Priority) {
        let alarm = DRIVER.alarms.borrow(cs);
        alarm.timestamp.set(u64::MAX);

        unsafe {
            let mrcc = crate::pac::mrcc::MRCC0::instance().regs();
            mrcc.MRCC_OSTIMER0_CLKSEL().modify(|r| r.set_MUX(0b10));
            mrcc.MRCC_GLB_RST1().modify(|r| r.set_OSTIMER0(true));
            // mrcc.MRCC_GLB_RST1().modify(|r| r.set_OSTIMER0(false));
            mrcc.MRCC_GLB_CC1().modify(|r| r.set_OSTIMER0(true));
        }

        interrupt::OS_EVENT.disable();

        let ostimer = self.block();
        ostimer.OSEVENT_CTRL().modify(|r| {
            r.set_OSTIMER_INTENA(false);
            r.set_DEBUG_EN(false);
        });
        ostimer.MATCH_L().write_value(0xFFFF_FFFF);
        ostimer.MATCH_H().write(|r| r.set_MATCH_VALUE(0xFFFF));

        interrupt::OS_EVENT.unpend();
        interrupt::OS_EVENT.set_priority(priority);
        unsafe { interrupt::OS_EVENT.enable() }
    }

    fn set_alarm(&self, cs: CriticalSection, timestamp: u64) -> bool {
        let alarm = self.alarms.borrow(cs);
        alarm.timestamp.set(timestamp);

        let ostimer = self.block();

        while ostimer.OSEVENT_CTRL().read().MATCH_WR_RDY() {}

        let t = self.now();
        if timestamp <= t {
            ostimer
                .OSEVENT_CTRL()
                .modify(|r| r.set_OSTIMER_INTENA(false));
            alarm.timestamp.set(u64::MAX);
            return false;
        }

        let gray_timestamp = dec_to_gray(timestamp);

        ostimer
            .MATCH_L()
            .write_value((gray_timestamp as u32) & 0xFFFF_FFFF);
        ostimer
            .MATCH_H()
            .write(|r| r.set_MATCH_VALUE((gray_timestamp >> 32) as u16));
        ostimer
            .OSEVENT_CTRL()
            .modify(|r| r.set_OSTIMER_INTENA(true));

        true
    }

    fn block(&self) -> crate::pac::ostimer::OSTIMER {
        unsafe { crate::pac::ostimer::OSTIMER0::instance().regs() }
    }

    #[cfg(feature = "rt")]
    fn on_interrupt(&self) {
        critical_section::with(|cs| {
            let ostimer = self.block();
            if ostimer.OSEVENT_CTRL().read().OSTIMER_INTRFLAG() {
                ostimer.OSEVENT_CTRL().modify(|r| {
                    r.set_OSTIMER_INTENA(false);
                    r.set_OSTIMER_INTRFLAG(true);
                });
                self.trigger_alarm(cs);
            }
        });
    }

    #[cfg(feature = "rt")]
    fn trigger_alarm(&self, cs: CriticalSection) {
        let mut next = self
            .queue
            .borrow(cs)
            .borrow_mut()
            .next_expiration(self.now());
        while !self.set_alarm(cs, next) {
            next = self
                .queue
                .borrow(cs)
                .borrow_mut()
                .next_expiration(self.now());
        }
    }
}
impl Driver for OsTimerDriver {
    fn now(&self) -> u64 {
        let ostimer = self.block();
        let mut t = ostimer.EVTIMERH().read().EVTIMER_COUNT_VALUE() as u64;
        t <<= 32;
        t |= ostimer.EVTIMERL().read() as u64;
        gray_to_dec(t)
    }

    fn schedule_wake(&self, at: u64, waker: &core::task::Waker) {
        critical_section::with(|cs| {
            let mut queue = self.queue.borrow(cs).borrow_mut();

            if queue.schedule_wake(at, waker) {
                let mut next = queue.next_expiration(self.now());
                while !self.set_alarm(cs, next) {
                    next = queue.next_expiration(self.now());
                }
            }
        });
    }
}
embassy_time_driver::time_driver_impl!(static DRIVER: OsTimerDriver = OsTimerDriver {
    alarms: Mutex::const_new(CriticalSectionRawMutex::new(), AlarmState::new()),
    queue: Mutex::const_new(CriticalSectionRawMutex::new(), RefCell::new(Queue::new())),
});

#[cfg(feature = "rt")]
#[interrupt]
fn OS_EVENT() {
    DRIVER.on_interrupt()
}

fn gray_to_dec(gray: u64) -> u64 {
    let mut dec = gray;

    dec ^= dec >> 1;
    dec ^= dec >> 2;
    dec ^= dec >> 4;
    dec ^= dec >> 8;
    dec ^= dec >> 16;
    dec ^= dec >> 32;

    dec
}
fn dec_to_gray(dec: u64) -> u64 {
    let gray = dec;
    gray ^ (gray >> 1)
}

pub(crate) fn init(cs: CriticalSection, priority: interrupt::Priority) {
    DRIVER.init(cs, priority);
}
