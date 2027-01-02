//! The calls through a pointer, in a whole project.

use std::io;
use std::sync::Arc;

use c_linker::kept::Kept;
use c_linker::pointers::{CalledNames, FilePointers, PointerLinks};
use c_linker::system::System as LinkedSystem;
use c_linker::types::Typed;
use c_linker::{FileId, Project};

use super::system::System;
use super::{Reader, in_parallel};

/// Follows the types of all the files, to know which functions each call through a field can reach. For Linux, this takes
/// longer than reading the project: nothing else needs it.
pub fn follow_pointers(project: &mut Project, reader: &Reader, system: &System) -> io::Result<()> {
    let links = pointer_links(project, reader, system)?;
    project.set_pointers(links);
    Ok(())
}

/// The same, for a project that something else can read in the meantime.
pub fn pointer_links(
    project: &Project,
    reader: &Reader,
    system: &System,
) -> io::Result<PointerLinks> {
    let read = |path: &str| -> Option<Arc<[u8]>> { Some(reader.read(path).ok()?.into()) };
    let kept = Kept::default();
    let system = LinkedSystem {
        project: &system.project,
        main: System::MAIN,
        headers: &system.headers,
    };
    let typed = Typed::new(project, Some(system), &read, Some(&kept));
    let names = CalledNames::new(project);
    let files: Vec<FileId> = project.files().collect();
    let found = in_parallel(&files, |&file| {
        Ok((file, FilePointers::read(&typed, file, &names)))
    })?;
    Ok(PointerLinks::new(&typed, found))
}
