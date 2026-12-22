#![forbid(unsafe_code)]

mod args;
mod extract;
mod tui;

use anstream::println;
use args::{Args, Command};
use clap::Parser;
use inno::Inno;

fn main() -> anyhow::Result<()> {
    let (path, password, command) = Args::parse().into_parts();

    let mut inno = match password {
        Some(password) => Inno::open_with_password(&path, &password)?,
        None => Inno::open(&path)?,
    };

    match command {
        Command::View => tui::run(&inno)?,
        Command::Dump => println!("{:#?}", inno.inner),
        Command::Extract {
            destination,
            filter,
        } => extract::run(&mut inno, &destination, filter.as_ref())?,
    }

    Ok(())
}
