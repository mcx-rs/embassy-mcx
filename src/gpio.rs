//! General Purpose Input/Output (GPIO)

#![macro_use]

use core::{
    pin::Pin as FuturePin,
    task::{Context, Poll},
};

use critical_section::CriticalSection;
use embassy_hal_internal::{Peri, PeripheralType, impl_peripheral};
use embassy_sync::waitqueue::AtomicWaker;

/// GPIO pin trait.
#[allow(private_bounds)]
pub trait Pin: PeripheralType + Into<AnyPin> + SealedPin + Sized + 'static {
    /// Number of the pin within the port.
    #[inline]
    fn pin(&self) -> u8 {
        self._pin()
    }

    /// Port of the pin.
    #[inline]
    fn port(&self) -> u8 {
        self._port()
    }
}

/// Pull resistor configuration.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Pull {
    /// No pull.
    None,
    /// Internal pull-up resistor.
    Up,
    /// Internal pull-down resistor.
    Down,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Speed {
    Slow,
    Fast,
}

/// Digital input or output level.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Level {
    Low,
    High,
}

#[repr(u8)]
#[derive(Default, Debug, PartialEq, Eq, Clone, Copy)]
pub enum InterruptLevel {
    #[default]
    Disabled = 0u8,
    DMARisingEdge = 1u8,
    DMAFallingEdge = 2u8,
    DMAEitherEdge = 3u8,
    FlagRisingEdge = 5u8,
    FlagFallingEdge = 6u8,
    FlagEitherEdge = 7u8,
    IrqLogicZero = 8u8,
    IrqRisingEdge = 9u8,
    IrqFallingEdge = 0xA,
    IrqEitherEdge = 0xB,
    IrqLogicOne = 0xC,
    ActiveHighTriggerOutputEnable = 0xD,
    ActiveKiwTruggerOutputEnable = 0xE,
}

/// Type-erased GPIO pin.
pub struct AnyPin {
    pub(crate) port_pin: u8,
}

/// GPIO flexible pin.
///
/// This pin can either be a disconnected, input, or output pin, or both.
/// The level register bit will remain set while not in output mode, so the
/// pin's level will be 'remembered' when it is not in output mode.
pub struct Flex<'d> {
    pub(crate) pin: Peri<'d, AnyPin>,
}

/// GPIO input driver.
pub struct Input<'d> {
    pub(crate) pin: Flex<'d>,
}

/// GPIO output driver.
pub struct Output<'d> {
    pub(crate) pin: Flex<'d>,
}

/// GPIO output open-drain driver.
pub struct OutputOpenDrain<'d> {
    pub(crate) pin: Flex<'d>,
}

#[must_use = "futures do nothing unless you `.await` or poll them"]
pub struct InputFuture<'d> {
    pin: Peri<'d, AnyPin>,
}

pub(crate) trait SealedPin {
    fn port_pin(&self) -> u8;

    #[inline]
    fn _pin(&self) -> u8 {
        self.port_pin() % 32
    }

    #[inline]
    fn _port(&self) -> u8 {
        self.port_pin() / 32
    }
}

impl AnyPin {
    /// Unsafely create and `AnyPin` from a port and pin number.
    ///
    /// `port_pin` is `port_num * 32 + pin_num`.
    #[inline]
    pub unsafe fn steal(port_pin: u8) -> Peri<'static, Self> {
        unsafe { Peri::new_unchecked(Self { port_pin }) }
    }

    #[inline]
    fn port_block(&self) -> crate::pac::port::PORT {
        unsafe {
            crate::pac::port::PORT::from_ptr(
                crate::pac::port::ADDRESSES[self._port() as usize] as _,
            )
        }
    }

    #[inline]
    fn gpio_block(&self) -> crate::pac::gpio::GPIO {
        unsafe {
            crate::pac::gpio::GPIO::from_ptr(
                crate::pac::gpio::ADDRESSES[self._port() as usize] as _,
            )
        }
    }
}
impl_peripheral!(AnyPin);
impl Pin for AnyPin {}
impl SealedPin for AnyPin {
    #[inline]
    fn port_pin(&self) -> u8 {
        self.port_pin
    }
}

impl<'d> Flex<'d> {
    /// Wrap the pin in a `Flex`
    ///
    /// The pin remains disconnected. The initial output level is unspecified,
    /// but can be changed before the pin is put into output mode.
    #[inline]
    pub fn new(pin: Peri<'d, impl Pin>) -> Self {
        Self { pin: pin.into() }
    }

    /// Put the pin into input mode.
    #[inline]
    pub fn set_as_input(&mut self, pull: Pull) {
        let pin = self.pin._pin() as usize;
        let gpio = self.pin.gpio_block();
        let port = self.pin.port_block();

        port.PCR(pin).modify(|r| {
            r.set_PE(pull != Pull::None); // Enable/Disable pull resistor.
            r.set_PS(pull == Pull::Up); // Select pull resistor.
            r.set_ODE(false); // Disable Open-Drain.
            r.set_MUX(0); // Set MUX to 0 for GPIO.
            r.set_IBE(true); // Set to digital function.
        });
        gpio.PDDR().modify(|r| r.set_PDD(pin, false)); // Set GPIO pin to digital input.
    }

    /// Put the pin into output mode.
    ///
    /// The pin level will be whatever was set before (or low by default).
    /// If you want it to begin at a specific level, call `set_high`/`set_low`
    /// on the pin first.
    #[inline]
    pub fn set_as_output(&mut self, speed: Speed) {
        let pin = self.pin._pin() as usize;
        let port = self.pin.port_block();
        let gpio = self.pin.gpio_block();

        port.PCR(pin).modify(|r| {
            r.set_PE(false); // Disable pull resistor.
            r.set_ODE(false); // Disable Open-Drain.
            r.set_MUX(0); // Set MUX to 0 for GPIO.
            r.set_SRE(speed == Speed::Fast); // Set slew rate.
            r.set_IBE(true); // Set to digital function.
        });
        gpio.PDDR().modify(|r| r.set_PDD(pin, true)); // Set GPIO pin to digital output.
    }

    /// Put the pin into input + open-drain output mode.
    ///
    /// The hardware will drive the line low if you set it to low, and will leave
    /// it floating if you set it to high, in which case you can read the input to
    /// figure out whether another device is driving the line low.
    ///
    /// The pin level will be whatever was set before (or low by default).
    /// If you want it to begin at a specific level, call `set_high`/`set_low`
    /// on the pin first.
    #[inline]
    pub fn set_as_input_output(&mut self, speed: Speed, pull: Pull) {
        let pin = self.pin._pin() as usize;
        let port = self.pin.port_block();
        let gpio = self.pin.gpio_block();

        port.PCR(pin).modify(|r| {
            r.set_PE(pull != Pull::None);
            r.set_PS(pull == Pull::Up);
            r.set_ODE(true);
            r.set_MUX(0);
            r.set_SRE(speed == Speed::Fast);
            r.set_IBE(true);
        });
        gpio.PDDR().modify(|r| r.set_PDD(pin, true));
    }

    /// Put the pin into disconnected mode.
    #[inline]
    pub fn set_as_disconnected(&mut self) {
        self.set_as_input(Pull::None);
    }

    /// Get whether the pin input level is high.
    #[inline]
    pub fn is_high(&self) -> bool {
        let pin = self.pin._pin() as usize;
        let gpio = self.pin.gpio_block();
        gpio.PDR(pin).read().0 > 0
    }

    /// Get whether the pin input level is low.
    #[inline]
    pub fn is_low(&self) -> bool {
        let pin = self.pin._pin() as usize;
        let gpio = self.pin.gpio_block();
        gpio.PDR(pin).read().0 == 0
    }

    /// Get the pin input level.
    #[inline]
    pub fn get_level(&self) -> Level {
        self.is_high().into()
    }

    /// Set the output as high.
    #[inline]
    pub fn set_high(&mut self) {
        let pin = self.pin._pin() as usize;
        let gpio = self.pin.gpio_block();

        gpio.PDR(pin).write_value(crate::pac::gpio::regs::PDR(1));
    }

    /// Set the output as low.
    #[inline]
    pub fn set_low(&mut self) {
        let pin = self.pin._pin() as usize;
        let gpio = self.pin.gpio_block();

        gpio.PDR(pin).write_value(crate::pac::gpio::regs::PDR(0));
    }

    /// Toggle the output level.
    #[inline]
    pub fn toggle(&mut self) {
        let pin = self.pin._pin() as usize;
        let gpio = self.pin.gpio_block();

        gpio.PTOR().write(|r| r.0 = 1 << pin);
    }

    /// Set the output level.
    #[inline]
    pub fn set_level(&mut self, level: Level) {
        match level {
            Level::High => self.set_high(),
            Level::Low => self.set_low(),
        }
    }

    /// Is the output pin set as high?
    #[inline]
    pub fn is_set_high(&self) -> bool {
        let pin = self.pin._pin() as usize;
        let gpio = self.pin.gpio_block();
        gpio.PDOR().read().PDO(pin)
    }

    /// Is the output pin set as low?
    #[inline]
    pub fn is_set_low(&self) -> bool {
        let pin = self.pin._pin() as usize;
        let gpio = self.pin.gpio_block();
        !gpio.PDOR().read().PDO(pin)
    }

    /// What level output is set to.
    #[inline]
    pub fn get_output_level(&self) -> Level {
        self.is_set_high().into()
    }

    #[inline]
    pub async fn wait_for_high(&mut self) {
        InputFuture::new(self.pin.reborrow(), InterruptLevel::IrqLogicOne).await;
    }

    #[inline]
    pub async fn wait_for_low(&mut self) {
        InputFuture::new(self.pin.reborrow(), InterruptLevel::IrqLogicZero).await;
    }

    #[inline]
    pub async fn wait_for_rising_edge(&mut self) {
        InputFuture::new(self.pin.reborrow(), InterruptLevel::IrqRisingEdge).await;
    }

    #[inline]
    pub async fn wait_for_falling_edge(&mut self) {
        InputFuture::new(self.pin.reborrow(), InterruptLevel::IrqRisingEdge).await;
    }

    #[inline]
    pub async fn wait_for_any_edge(&mut self) {
        InputFuture::new(self.pin.reborrow(), InterruptLevel::IrqRisingEdge).await;
    }
}
impl<'d> Drop for Flex<'d> {
    #[inline]
    fn drop(&mut self) {
        self.set_as_disconnected();
    }
}

impl<'d> Input<'d> {
    /// Create GPIO input driver for a [Pin] with the provided [Pull] configuration.
    #[inline]
    pub fn new(pin: Peri<'d, impl Pin>, pull: Pull) -> Self {
        let mut pin = Flex::new(pin);
        pin.set_as_input(pull);
        Self { pin }
    }

    /// Get whether the pin input level is high.
    #[inline]
    pub fn is_high(&self) -> bool {
        self.pin.is_high()
    }

    /// Get whether the pin input level is low.
    #[inline]
    pub fn is_low(&self) -> bool {
        self.pin.is_low()
    }

    /// Get the current pin input level.
    #[inline]
    pub fn get_level(&self) -> Level {
        self.pin.get_level()
    }

    #[inline]
    pub async fn wait_for_high(&mut self) {
        self.pin.wait_for_high().await;
    }

    #[inline]
    pub async fn wait_for_low(&mut self) {
        self.pin.wait_for_low().await;
    }

    #[inline]
    pub async fn wait_for_rising_edge(&mut self) {
        self.pin.wait_for_rising_edge().await;
    }

    #[inline]
    pub async fn wait_for_falling_edge(&mut self) {
        self.pin.wait_for_falling_edge().await;
    }

    #[inline]
    pub async fn wait_for_any_edge(&mut self) {
        self.pin.wait_for_any_edge().await;
    }
}

impl<'d> Output<'d> {
    /// Create GPIO output driver for a [Pin] with the provided [Level] and [Speed] configuration.
    #[inline]
    pub fn new(pin: Peri<'d, impl Pin>, initial_output: Level, speed: Speed) -> Self {
        let mut pin = Flex::new(pin);
        pin.set_level(initial_output);
        pin.set_as_output(speed);
        Self { pin }
    }

    /// Set the output as high.
    #[inline]
    pub fn set_high(&mut self) {
        self.pin.set_high();
    }

    /// Set the output as low.
    #[inline]
    pub fn set_low(&mut self) {
        self.pin.set_low();
    }

    /// Set the output level.
    #[inline]
    pub fn set_level(&mut self, level: Level) {
        self.pin.set_level(level)
    }

    /// Is the output pin set as high.
    #[inline]
    pub fn is_set_high(&self) -> bool {
        self.pin.is_set_high()
    }

    /// Is the output pin set as low.
    #[inline]
    pub fn is_set_low(&self) -> bool {
        self.pin.is_set_low()
    }

    /// What level output is set to.
    #[inline]
    pub fn get_output_level(&self) -> Level {
        self.pin.get_output_level()
    }

    /// Toggle pin output.
    #[inline]
    pub fn toggle(&mut self) {
        self.pin.toggle();
    }
}

impl<'d> OutputOpenDrain<'d> {
    /// Create a new GPIO open drain output driver for a [Pin] with the provided [Level] and [Speed].
    #[inline]
    pub fn new(pin: Peri<'d, impl Pin>, initial_output: Level, speed: Speed, pull: Pull) -> Self {
        let mut pin = Flex::new(pin);
        pin.set_level(initial_output);
        pin.set_as_input_output(speed, pull);
        Self { pin }
    }

    /// Get whether the pin input level is high.
    #[inline]
    pub fn is_high(&self) -> bool {
        self.pin.is_high()
    }

    /// Get whether the pin input level is low.
    #[inline]
    pub fn is_low(&self) -> bool {
        self.pin.is_low()
    }

    /// Get the current pin input level.
    #[inline]
    pub fn get_level(&self) -> Level {
        self.pin.get_level()
    }

    /// Set the output as high.
    #[inline]
    pub fn set_high(&mut self) {
        self.pin.set_high();
    }

    /// Set the output as low.
    #[inline]
    pub fn set_low(&mut self) {
        self.pin.set_low();
    }

    /// Set the output level.
    #[inline]
    pub fn set_level(&mut self, level: Level) {
        self.pin.set_level(level)
    }

    /// Is the output pin set as high.
    #[inline]
    pub fn is_set_high(&self) -> bool {
        self.pin.is_set_high()
    }

    /// Is the output pin set as low.
    #[inline]
    pub fn is_set_low(&self) -> bool {
        self.pin.is_set_low()
    }

    /// What level output is set to.
    #[inline]
    pub fn get_output_level(&self) -> Level {
        self.pin.get_output_level()
    }

    /// Toggle pin output.
    #[inline]
    pub fn toggle(&mut self) {
        self.pin.toggle();
    }

    #[inline]
    pub async fn wait_for_high(&mut self) {
        self.pin.wait_for_high().await;
    }

    #[inline]
    pub async fn wait_for_low(&mut self) {
        self.pin.wait_for_low().await;
    }

    #[inline]
    pub async fn wait_for_rising_edge(&mut self) {
        self.pin.wait_for_rising_edge().await;
    }

    #[inline]
    pub async fn wait_for_falling_edge(&mut self) {
        self.pin.wait_for_falling_edge().await;
    }

    #[inline]
    pub async fn wait_for_any_edge(&mut self) {
        self.pin.wait_for_any_edge().await;
    }
}

impl<'d> InputFuture<'d> {
    fn new(pin: Peri<'d, AnyPin>, level: InterruptLevel) -> Self {
        pin.gpio_block().ICR(pin.pin() as usize).write(|r| {
            r.set_IRQC(level as u8); // Set interrupt configuration
            r.set_ISF(true); // Clear any previous interrupt flag
        });
        Self { pin }
    }

    #[inline]
    fn waker(&self) -> &'static AtomicWaker {
        &crate::_generated::_gpio::wakers::GPIO_WAKERS[self.pin.port() as usize]
            [self.pin.pin() as usize]
    }

    #[inline]
    fn icr(&self) -> crate::pac::common::Reg<crate::pac::gpio::regs::ICR, crate::pac::common::RW> {
        self.pin.gpio_block().ICR(self.pin.pin() as usize)
    }
}
impl<'d> Future for InputFuture<'d> {
    type Output = ();

    fn poll(self: FuturePin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let waker = self.waker();
        waker.register(cx.waker());

        if self.icr().read().ISF() {
            self.icr().write(|r| r.set_ISF(true)); // Clear interrupt flag
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

impl From<bool> for Level {
    fn from(value: bool) -> Self {
        match value {
            true => Self::High,
            false => Self::Low,
        }
    }
}
impl From<Level> for bool {
    fn from(value: Level) -> Self {
        match value {
            Level::Low => false,
            Level::High => true,
        }
    }
}

/// IRQ handler for GPIO.
#[cfg(feature = "rt")]
pub(crate) fn irq_handler(gpion: u8, wakers: &[embassy_sync::waitqueue::AtomicWaker]) {
    let gpio = unsafe {
        crate::pac::gpio::GPIO::from_ptr(crate::pac::gpio::ADDRESSES[gpion as usize] as _)
    };
    for pin in 0..wakers.len() {
        if gpio.ICR(pin).read().ISF() {
            // Disable any interrupt but do not clear interrupt flag
            gpio.ICR(pin).write(|r| r.set_IRQC(0));
            wakers[pin].wake();
        }
    }
}

#[inline]
pub(crate) unsafe fn init(_cs: CriticalSection) {
    unsafe { crate::_generated::_init_ports() }
    crate::_generated::_gpio::enable_irq();
}

macro_rules! impl_pin {
    ($type:ident, $port_num:expr, $pin_num:expr) => {
        impl crate::gpio::Pin for peripherals::$type {}
        impl crate::gpio::SealedPin for peripherals::$type {
            #[inline]
            fn port_pin(&self) -> u8 {
                $port_num * 32 + $pin_num
            }
        }
        impl From<peripherals::$type> for crate::gpio::AnyPin {
            fn from(_val: peripherals::$type) -> Self {
                Self {
                    port_pin: $port_num * 32 + $pin_num,
                }
            }
        }
    };
}

mod eh02_impl {
    use core::convert::Infallible;

    use super::{Flex, Input, Output, OutputOpenDrain};

    impl<'d> embedded_hal_02::digital::v2::InputPin for Input<'d> {
        type Error = Infallible;
        #[inline]
        fn is_high(&self) -> Result<bool, Self::Error> {
            Ok(self.is_high())
        }
        #[inline]
        fn is_low(&self) -> Result<bool, Self::Error> {
            Ok(self.is_low())
        }
    }
    impl<'d> embedded_hal_02::digital::v2::OutputPin for Output<'d> {
        type Error = Infallible;
        #[inline]
        fn set_high(&mut self) -> Result<(), Self::Error> {
            self.set_high();
            Ok(())
        }
        #[inline]
        fn set_low(&mut self) -> Result<(), Self::Error> {
            self.set_low();
            Ok(())
        }
    }
    impl<'d> embedded_hal_02::digital::v2::StatefulOutputPin for Output<'d> {
        #[inline]
        fn is_set_high(&self) -> Result<bool, Self::Error> {
            Ok(self.is_set_high())
        }
        #[inline]
        fn is_set_low(&self) -> Result<bool, Self::Error> {
            Ok(self.is_set_low())
        }
    }
    impl<'d> embedded_hal_02::digital::v2::ToggleableOutputPin for Output<'d> {
        type Error = Infallible;
        #[inline]
        fn toggle(&mut self) -> Result<(), Self::Error> {
            self.toggle();
            Ok(())
        }
    }
    impl<'d> embedded_hal_02::digital::v2::InputPin for OutputOpenDrain<'d> {
        type Error = Infallible;
        #[inline]
        fn is_high(&self) -> Result<bool, Self::Error> {
            Ok(self.is_high())
        }
        #[inline]
        fn is_low(&self) -> Result<bool, Self::Error> {
            Ok(self.is_low())
        }
    }
    impl<'d> embedded_hal_02::digital::v2::OutputPin for OutputOpenDrain<'d> {
        type Error = Infallible;
        #[inline]
        fn set_high(&mut self) -> Result<(), Self::Error> {
            self.set_high();
            Ok(())
        }
        #[inline]
        fn set_low(&mut self) -> Result<(), Self::Error> {
            self.set_low();
            Ok(())
        }
    }
    impl<'d> embedded_hal_02::digital::v2::StatefulOutputPin for OutputOpenDrain<'d> {
        #[inline]
        fn is_set_high(&self) -> Result<bool, Self::Error> {
            Ok(self.is_set_high())
        }
        #[inline]
        fn is_set_low(&self) -> Result<bool, Self::Error> {
            Ok(self.is_set_low())
        }
    }
    impl<'d> embedded_hal_02::digital::v2::ToggleableOutputPin for OutputOpenDrain<'d> {
        type Error = Infallible;
        #[inline]
        fn toggle(&mut self) -> Result<(), Self::Error> {
            self.toggle();
            Ok(())
        }
    }
    impl<'d> embedded_hal_02::digital::v2::InputPin for Flex<'d> {
        type Error = Infallible;
        #[inline]
        fn is_high(&self) -> Result<bool, Self::Error> {
            Ok(self.is_high())
        }
        #[inline]
        fn is_low(&self) -> Result<bool, Self::Error> {
            Ok(self.is_low())
        }
    }
    impl<'d> embedded_hal_02::digital::v2::OutputPin for Flex<'d> {
        type Error = Infallible;
        #[inline]
        fn set_high(&mut self) -> Result<(), Self::Error> {
            self.set_high();
            Ok(())
        }
        #[inline]
        fn set_low(&mut self) -> Result<(), Self::Error> {
            self.set_low();
            Ok(())
        }
    }
    impl<'d> embedded_hal_02::digital::v2::StatefulOutputPin for Flex<'d> {
        #[inline]
        fn is_set_high(&self) -> Result<bool, Self::Error> {
            Ok(self.is_set_high())
        }
        #[inline]
        fn is_set_low(&self) -> Result<bool, Self::Error> {
            Ok(self.is_set_low())
        }
    }
    impl<'d> embedded_hal_02::digital::v2::ToggleableOutputPin for Flex<'d> {
        type Error = Infallible;
        #[inline]
        fn toggle(&mut self) -> Result<(), Self::Error> {
            self.toggle();
            Ok(())
        }
    }
}
mod eh10_impl {
    use core::convert::Infallible;

    use super::{Flex, Input, Output, OutputOpenDrain};

    impl<'d> embedded_hal_1::digital::ErrorType for Input<'d> {
        type Error = Infallible;
    }
    impl<'d> embedded_hal_1::digital::InputPin for Input<'d> {
        #[inline]
        fn is_high(&mut self) -> Result<bool, Self::Error> {
            Ok((*self).is_high())
        }
        #[inline]
        fn is_low(&mut self) -> Result<bool, Self::Error> {
            Ok((*self).is_low())
        }
    }
    impl<'d> embedded_hal_1::digital::ErrorType for Output<'d> {
        type Error = Infallible;
    }
    impl<'d> embedded_hal_1::digital::OutputPin for Output<'d> {
        #[inline]
        fn set_high(&mut self) -> Result<(), Self::Error> {
            Ok(self.set_high())
        }
        #[inline]
        fn set_low(&mut self) -> Result<(), Self::Error> {
            Ok(self.set_low())
        }
    }
    impl<'d> embedded_hal_1::digital::StatefulOutputPin for Output<'d> {
        #[inline]
        fn is_set_high(&mut self) -> Result<bool, Self::Error> {
            Ok((*self).is_set_high())
        }
        #[inline]
        fn is_set_low(&mut self) -> Result<bool, Self::Error> {
            Ok((*self).is_set_low())
        }
    }
    impl<'d> embedded_hal_1::digital::ErrorType for OutputOpenDrain<'d> {
        type Error = Infallible;
    }
    impl<'d> embedded_hal_1::digital::InputPin for OutputOpenDrain<'d> {
        #[inline]
        fn is_high(&mut self) -> Result<bool, Self::Error> {
            Ok((*self).is_high())
        }
        #[inline]
        fn is_low(&mut self) -> Result<bool, Self::Error> {
            Ok((*self).is_low())
        }
    }
    impl<'d> embedded_hal_1::digital::OutputPin for OutputOpenDrain<'d> {
        #[inline]
        fn set_high(&mut self) -> Result<(), Self::Error> {
            Ok(self.set_high())
        }
        #[inline]
        fn set_low(&mut self) -> Result<(), Self::Error> {
            Ok(self.set_low())
        }
    }
    impl<'d> embedded_hal_1::digital::StatefulOutputPin for OutputOpenDrain<'d> {
        #[inline]
        fn is_set_high(&mut self) -> Result<bool, Self::Error> {
            Ok((*self).is_set_high())
        }
        #[inline]
        fn is_set_low(&mut self) -> Result<bool, Self::Error> {
            Ok((*self).is_set_low())
        }
    }
    impl<'d> embedded_hal_1::digital::ErrorType for Flex<'d> {
        type Error = Infallible;
    }
    impl<'d> embedded_hal_1::digital::InputPin for Flex<'d> {
        #[inline]
        fn is_high(&mut self) -> Result<bool, Self::Error> {
            Ok((*self).is_high())
        }
        #[inline]
        fn is_low(&mut self) -> Result<bool, Self::Error> {
            Ok((*self).is_low())
        }
    }
    impl<'d> embedded_hal_1::digital::OutputPin for Flex<'d> {
        #[inline]
        fn set_high(&mut self) -> Result<(), Self::Error> {
            Ok(self.set_high())
        }
        #[inline]
        fn set_low(&mut self) -> Result<(), Self::Error> {
            Ok(self.set_low())
        }
    }
    impl<'d> embedded_hal_1::digital::StatefulOutputPin for Flex<'d> {
        #[inline]
        fn is_set_high(&mut self) -> Result<bool, Self::Error> {
            Ok((*self).is_set_high())
        }
        #[inline]
        fn is_set_low(&mut self) -> Result<bool, Self::Error> {
            Ok((*self).is_set_low())
        }
    }
}
mod eh_async {
    use super::{Flex, Input, OutputOpenDrain};

    impl<'d> embedded_hal_async::digital::Wait for Flex<'d> {
        #[inline]
        async fn wait_for_high(&mut self) -> Result<(), Self::Error> {
            self.wait_for_high().await;
            Ok(())
        }
        #[inline]
        async fn wait_for_low(&mut self) -> Result<(), Self::Error> {
            self.wait_for_low().await;
            Ok(())
        }
        #[inline]
        async fn wait_for_rising_edge(&mut self) -> Result<(), Self::Error> {
            self.wait_for_rising_edge().await;
            Ok(())
        }
        #[inline]
        async fn wait_for_falling_edge(&mut self) -> Result<(), Self::Error> {
            self.wait_for_falling_edge().await;
            Ok(())
        }
        #[inline]
        async fn wait_for_any_edge(&mut self) -> Result<(), Self::Error> {
            self.wait_for_any_edge().await;
            Ok(())
        }
    }
    impl<'d> embedded_hal_async::digital::Wait for Input<'d> {
        #[inline]
        async fn wait_for_high(&mut self) -> Result<(), Self::Error> {
            self.wait_for_high().await;
            Ok(())
        }
        #[inline]
        async fn wait_for_low(&mut self) -> Result<(), Self::Error> {
            self.wait_for_low().await;
            Ok(())
        }
        #[inline]
        async fn wait_for_rising_edge(&mut self) -> Result<(), Self::Error> {
            self.wait_for_rising_edge().await;
            Ok(())
        }
        #[inline]
        async fn wait_for_falling_edge(&mut self) -> Result<(), Self::Error> {
            self.wait_for_falling_edge().await;
            Ok(())
        }
        #[inline]
        async fn wait_for_any_edge(&mut self) -> Result<(), Self::Error> {
            self.wait_for_any_edge().await;
            Ok(())
        }
    }
    impl<'d> embedded_hal_async::digital::Wait for OutputOpenDrain<'d> {
        #[inline]
        async fn wait_for_high(&mut self) -> Result<(), Self::Error> {
            self.wait_for_high().await;
            Ok(())
        }
        #[inline]
        async fn wait_for_low(&mut self) -> Result<(), Self::Error> {
            self.wait_for_low().await;
            Ok(())
        }
        #[inline]
        async fn wait_for_rising_edge(&mut self) -> Result<(), Self::Error> {
            self.wait_for_rising_edge().await;
            Ok(())
        }
        #[inline]
        async fn wait_for_falling_edge(&mut self) -> Result<(), Self::Error> {
            self.wait_for_falling_edge().await;
            Ok(())
        }
        #[inline]
        async fn wait_for_any_edge(&mut self) -> Result<(), Self::Error> {
            self.wait_for_any_edge().await;
            Ok(())
        }
    }
}
