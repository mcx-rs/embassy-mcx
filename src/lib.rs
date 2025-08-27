#![no_std]

use mcx_pac as pac;

pub mod gpio;

#[cfg(feature = "_time-driver")]
mod time_driver;

pub(crate) mod _generated {
    #![allow(dead_code)]
    #![allow(unused_imports)]
    #![allow(non_snake_case)]
    #![allow(missing_docs)]

    include!(concat!(env!("OUT_DIR"), "/_generated.rs"));
}
pub use crate::_generated::{Peripherals, interrupt, peripherals};

/// Macro to bind interrupts to handlers.
///
/// This defines the right interrupt handlers, and creates a unit struct (like `struct Irqs;`)
/// and implements the right [`Binding`]s for it. You can pass this struct to drivers to
/// prove at compile-time that the right interrupts have been bound.
///
/// Example of how to bind one interrupt:
///
/// ```rust,ignore
/// todo!();
/// ```
///
/// Example of how to bind multiple interrupts in a single macro invocation:
///
/// ```rust,ignore
/// todo!();
/// ```

// developer note: this macro can't be in `embassy-hal-internal` due to the use of `$crate`.
#[macro_export]
macro_rules! bind_interrupts {
    ($(#[$attr:meta])* $vis:vis struct $name:ident {
        $(
            $(#[cfg($cond_irq:meta)])?
            $irq:ident => $(
                $(#[cfg($cond_handler:meta)])?
                $handler:ty
            ),*;
        )*
    }) => {
        #[derive(Clone, Copy)]
        $(#[$attr])*
        $vis struct $name;

        $(
            #[allow(non_snake_case)]
            #[no_mangle]
            $(#[cfg($cond_irq)])?
            unsafe extern "C" fn $irq() {
                unsafe {
                    $(
                        $(#[cfg($cond_handler)])?
                        <$handler as $crate::interrupt::typelevel::Handler<$crate::interrupt::typelevel::$irq>::on_interrupt();
                    )*
                }
            }

            $(#[cfg($cond_irq)])?
            $crate::bind_interrupts!(@inner
                $(
                    $(#[cfg($cond_handler)])?
                    unsafe impl $crate::interrupt::typelevel::Binding<$crate::interrupt::typelevel::$irq, $handler> for $name {}
                )*
            )
        )*
    };

    (@inner $($t:tt)*) => {
        $($t)*
    };
}

/// `embassy-mcx` global configuration.
#[non_exhaustive]
#[derive(Clone, Copy)]
pub struct Config {
    #[cfg(feature = "_time-driver")]
    pub time_interrupt_priority: crate::interrupt::Priority,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            time_interrupt_priority: crate::interrupt::Priority::P0,
        }
    }
}

pub fn init(config: Config) -> Peripherals {
    critical_section::with(|cs| {
        let peripherals = Peripherals::take_with_cs(cs);
        unsafe { cortex_m::interrupt::enable() }

        unsafe {
            crate::gpio::init(cs);
        }

        #[cfg(feature = "_time-driver")]
        crate::time_driver::init(cs, config.time_interrupt_priority);

        peripherals
    })
}

pub mod mode {
    trait SealedMode {}

    /// Operation mode for a peripheral.
    #[allow(private_bounds)]
    pub trait Mode: SealedMode {}

    pub struct Blocking {}
    pub struct Async {}

    macro_rules! impl_mode {
        ($name:ident) => {
            impl SealedMode for $name {}
            impl Mode for $name {}
        };
    }
    impl_mode!(Blocking);
    impl_mode!(Async);
}
