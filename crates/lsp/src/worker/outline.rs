//! What the map draws: the files, and the links between them.

use std::fs;
use std::io;
use std::path::PathBuf;

use c_project::{IndexFile, Reader, pointer_links};
use lsp_server::RequestId;
use model::Outline;

use super::{Headers, Owner, Reply, Task, without_crash};
use crate::memory::give_memory_back;

impl Owner {
    /// It is for the code that is saved: the map has no file that is open.
    pub(super) fn give_outline(&mut self, id: RequestId) {
        self.settle();
        self.look_at_files();
        self.follow();
        if !self.is_renewed() {
            return self.wait_with(Task::Outline(id));
        }
        self.read_rest();
        let written = self.follow_pointers().and_then(|()| {
            let written = self.beside(|| without_crash(|| self.write_outline()));
            if let Some(project) = &mut self.project {
                project.forget_pointers();
            }
            written
        });
        give_memory_back();
        self.send(id, written.map(|path| Reply::new(path.to_string_lossy())));
    }

    /// For Linux, it is the longest part.
    fn follow_pointers(&mut self) -> io::Result<()> {
        let (Some(project), Some(Headers(system))) = (&self.project, &self.system) else {
            return Ok(());
        };
        let progress = self.editor.client.start("following the pointers");
        let reader = Reader::new(&self.folder);
        let links = self.beside(|| without_crash(|| pointer_links(project, &reader, system)));
        progress.end(None);
        if let Some(project) = &mut self.project {
            project.set_pointers(links?);
        }
        Ok(())
    }

    fn write_outline(&self) -> io::Result<PathBuf> {
        let Some(project) = &self.project else {
            return Err(io::Error::other("the project could not be read"));
        };
        let progress = self.editor.client.start("linking the files");
        let graph = c_graph::graph(project, |path| self.built.as_ref()?.when(path));
        let bytes = Outline::new(&graph).to_bytes();
        progress.end(None);
        let index = IndexFile::of(&self.folder);
        let index = index.ok_or_else(|| io::Error::other("there is no cache folder"))?;
        let path = index.path().with_extension("outline");
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        // Nobody can read a part of it.
        let part = path.with_extension("outline-part");
        fs::write(&part, bytes)?;
        fs::rename(&part, &path)?;
        Ok(path)
    }
}
