// #[cfg(feature = "time-driver-ostimer")]
// mod ostimer;
// #[cfg(feature = "time-driver-ostimer")]
// pub(crate) use ostimer::init;

use cfg_if::cfg_if;

cfg_if! {
    if #[cfg(feature = "time-driver-ostimer")] {
        mod ostimer;
        pub(crate) use ostimer::init;
    }
}
