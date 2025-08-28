use std::{
    collections::HashMap,
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

use mcx_pac::metadata::METADATA;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};

fn main() {
    generate();

    println!("cargo:rerun-if-changed=build.rs");
}

fn generate() {
    let peripherals = generate_peripherals_embassy_definition();
    let interrupts = generate_interrupts_embassy_definition();
    let init_ports = generate_init_ports();
    let gpio = generate_gpio();

    let tokens = quote! {
        #peripherals
        #interrupts
        #init_ports
        #gpio
    };

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let out_file = out_dir.join("_generated.rs");
    fs::write(&out_file, tokens.to_string()).unwrap();
    rustfmt(&out_file);
}

fn generate_init_ports() -> TokenStream {
    let peripherals: Vec<_> = METADATA
        .peripherals
        .iter()
        .filter(|p| p.name.starts_with("GPIO") || p.name.starts_with("PORT"))
        .filter(|p| p.control.is_some())
        .collect();
    let mut mrcc_registers: HashMap<u32, u32> = HashMap::new();
    let mut syscon_registers: HashMap<u32, u32> = HashMap::new();
    for periph in peripherals {
        let control = periph.control.as_ref().unwrap();
        if control.mrcc {
            *mrcc_registers.entry(control.regn).or_default() |= 1 << control.bitn;
        } else {
            *syscon_registers.entry(control.regn).or_default() |= 1 << control.bitn;
        }
    }

    if !mrcc_registers.is_empty() {
        let mut tokens = TokenStream::new();
        for (regn, mask) in mrcc_registers {
            let regn = regn as usize;
            tokens.extend(quote! {
                Reg::<u32, W>::from_ptr((ADDRESSES[0] + 0x04usize + 0x10usize * #regn) as _).write_value(#mask);
                Reg::<u32, W>::from_ptr((ADDRESSES[0] + 0x44usize + 0x10usize * #regn) as _).write_value(#mask);
            });
        }

        quote! {
            #[inline]
            pub(crate) unsafe fn _init_ports() {
                use crate::pac::common::{Reg, W};
                use crate::pac::mrcc::ADDRESSES;
                unsafe { #tokens }
            }
        }
    } else {
        quote! {}
    }
}

fn generate_peripherals_embassy_definition() -> TokenStream {
    let mut peripherals: Vec<_> = METADATA
        .pins
        .iter()
        .map(|pin| format_ident!("{}", pin.name))
        .collect();
    peripherals.extend(
        METADATA
            .peripherals
            .iter()
            .map(|p| format_ident!("{}", p.name)),
    );

    let pins: Vec<_> = METADATA
        .pins
        .iter()
        .map(|pin| {
            let splits: Vec<_> = pin.name.split("_").collect();
            let name = format_ident!("{}", pin.name);
            let port: u8 = splits[0].strip_prefix("P").unwrap().parse().unwrap();
            let pin: u8 = splits[1].parse().unwrap();
            quote! { impl_pin!(#name, #port, #pin); }
        })
        .collect();
    quote! {
        embassy_hal_internal::peripherals!(#(#peripherals),*);
        #(#pins)*
    }
}

fn generate_interrupts_embassy_definition() -> TokenStream {
    let interrupts: Vec<_> = METADATA
        .interrupts
        .iter()
        .map(|i| format_ident!("{}", i.name))
        .collect();

    quote! { embassy_hal_internal::interrupt_mod!(#(#interrupts,)*); }
}

fn generate_gpio() -> TokenStream {
    let mut tokens = TokenStream::new();

    let mut pin_max: HashMap<u8, u8> = HashMap::new();
    for pin in METADATA.pins {
        let splits: Vec<_> = pin.name.split("_").collect();
        let port: u8 = splits[0].strip_prefix("P").unwrap().parse().unwrap();
        let pin: u8 = splits[1].parse().unwrap();
        if *pin_max.entry(port).or_default() < pin {
            pin_max.insert(port, pin);
        }
    }
    let waker_tokens: TokenStream = {
        let n = pin_max.len();
        let wakers: Vec<_> = pin_max
            .iter()
            .map(|(port, size)| {
                let name = format_ident!("GPIO{}_WAKERS", port);
                let size = (*size + 1) as usize;
                quote! { static #name: [AtomicWaker; #size] = [const { AtomicWaker::new() }; #size]; }
            })
            .collect();
        let members = (0..n).map(|n| {
            let name = format_ident!("GPIO{}_WAKERS", n);
            quote! { &#name }
        });
        quote! {
            #(#wakers)*
            pub(crate) static GPIO_WAKERS: [&[AtomicWaker]; #n] = [
                #(#members),*
            ];
        }
    };

    let irq_handler_tokens: Vec<_> = METADATA
        .peripherals
        .iter()
        .filter(|p| p.name.starts_with("GPIO"))
        .map(|p| {
            let pname = format_ident!("{}", p.name);
            let mut tokens = TokenStream::new();
            for irq in p.interrupts {
                let irq_name = format_ident!("{}", irq.name);
                tokens.extend(quote! {
                    #[interrupt]
                    fn #irq_name() {
                        crate::gpio::irq_handler(crate::pac::gpio::#pname::number(), wakers::GPIO_WAKERS[crate::pac::gpio::#pname::number() as usize]);
                    }
                })
            }
            tokens
        })
        .collect();

    let enable_irq_tokens: Vec<_> = METADATA
        .interrupts
        .iter()
        .filter(|i| i.name.starts_with("GPIO"))
        .map(|i| {
            let name = format_ident!("{}", i.name);
            quote! {
                crate::interrupt::#name.unpend();
                unsafe { crate::interrupt::#name.enable() }
            }
        })
        .collect();

    tokens.extend(quote! {
        #[cfg(feature = "rt")]
        pub(crate) mod _gpio {
            pub(crate) mod wakers {
                use embassy_sync::waitqueue::AtomicWaker;
                #waker_tokens
            }

            use crate::pac::interrupt;
            #(#irq_handler_tokens)*

            pub(crate) fn enable_irq() {
                use embassy_hal_internal::interrupt::InterruptExt;
                #(#enable_irq_tokens)*
            }
        }
    });

    tokens
}

fn rustfmt(path: impl AsRef<Path>) {
    let path = path.as_ref();
    match Command::new("rustfmt").args([path]).output() {
        Err(e) => {
            eprintln!("failed to exec rustfmt {:?}: {:?}", path, e);
        }
        Ok(out) => {
            if !out.status.success() {
                eprintln!("rustfmt {:?} failed:", path);
                eprintln!("=== STDOUT:");
                std::io::stderr().write_all(&out.stdout).unwrap();
                eprintln!("=== STDERR:");
                std::io::stderr().write_all(&out.stderr).unwrap();
            }
        }
    }
}
