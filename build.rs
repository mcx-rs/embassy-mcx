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
    let tokens = quote! {
        #peripherals
        #interrupts
        #init_ports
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
    let peripherals: Vec<_> = METADATA
        .pins
        .iter()
        .map(|pin| format_ident!("{}", pin.name))
        .collect();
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
    quote! {
        embassy_hal_internal::interrupt_mod!(#(#interrupts,)*);
    }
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
