//! Load a program the way the CLI does: the checker's prelude knows the newer
//! host operations and the bundled modules carry the wrappers that call them.
use shiki_interpreter::{
    standard_extension, standard_module, sync_api::Prelude, with_standard_module,
};
use shiki_syntax::{Fallible, Program, load};
use std::{cell::RefCell, io::ErrorKind};

/// `local` provides a module of the program itself.
pub fn load_extended(source: &str, local: impl Fn(&str) -> Option<String>) -> Fallible<Program> {
    let prelude = RefCell::new(Prelude::default());
    let mut sources = vec![("@".to_owned(), source.to_owned())];
    let entry = prelude.borrow_mut().prepare(source);
    let mut program = load(&entry, |path, _| {
        let mut text =
            with_standard_module(path, local(path).ok_or_else(|| ErrorKind::NotFound.into()))?;
        if let Some(extension) = standard_extension(path)
            && standard_module(path) == Some(text.as_str())
        {
            text.push_str(extension);
        }
        let prepared = prelude.borrow_mut().prepare(&text);
        sources.push((path.to_owned(), text));
        Ok(prepared)
    })?;
    prelude.into_inner().install(&mut program, &mut sources)?;
    shiki_interpreter::sync_api::resolve_closes(&mut program);
    Ok(program)
}
