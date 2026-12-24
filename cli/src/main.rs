#![forbid(unsafe_code)]

mod args;
mod extract;
mod tui;

use std::{fs::File, io::BufReader, path::Path};

use anstream::{eprintln, println};
use anyhow::Context;
use args::{Args, Command, PASSWORD_VARIABLE, Password};
use inno::{Inno, error::InnoError};

fn main() -> anyhow::Result<()> {
    let (path, password, command) = Args::read().into_parts();

    let mut inno = open(&path, password)?;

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

/// Opens the installer, with the password if there is one.
///
/// A password given on the command line must be right. One from INNEX_PASSWORD may have been left
/// there for another installer, so it is used only if this installer needs a password. If it is
/// wrong for an installer that can be read without it, that is reported rather than fatal. If the
/// installer cannot be read without it, the error names the variable, since no password was typed.
fn open(path: &Path, password: Option<Password>) -> anyhow::Result<Inno<BufReader<File>>> {
    let Some(password) = password else {
        return Ok(Inno::open(path)?);
    };
    if !password.from_environment {
        return Ok(Inno::open_with_password(path, &password.value)?);
    }

    match Inno::open(path) {
        Ok(mut inno) => {
            if let Err(error) = inno.set_password(&password.value) {
                eprintln!("Warning: not using {PASSWORD_VARIABLE}: {error}");
            }
            Ok(inno)
        }
        Err(InnoError::PasswordRequired) => Inno::open_with_password(path, &password.value)
            .with_context(|| format!("using the password in {PASSWORD_VARIABLE}")),
        Err(error) => Err(error.into()),
    }
}
