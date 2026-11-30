use std::io;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use dyn_fs::asynch::AsyncFileSystem;

pub struct GrassFs {
  fs: Arc<dyn AsyncFileSystem>,
  tokio: tokio::runtime::Handle,
  root_dir: PathBuf,
}

impl std::fmt::Debug for GrassFs {
  fn fmt(
    &self,
    f: &mut std::fmt::Formatter<'_>,
  ) -> std::fmt::Result {
    f.debug_tuple("GrassFs").finish()
  }
}

impl GrassFs {
  pub fn new(
    fs: &Arc<dyn AsyncFileSystem>,
    root_dir: &Path,
    tokio: tokio::runtime::Handle,
  ) -> Self {
    Self {
      fs: Arc::clone(fs),
      tokio,
      root_dir: normalize(root_dir),
    }
  }

  /// `grass` resolves `@use`/`@import` through this file system directly,
  /// bypassing the request resolver, so confinement to the served directory has
  /// to be enforced here. Without it a stylesheet could read any path on the
  /// host, for example `@use "../../../../etc/passwd"`.
  ///
  /// The check is lexical and the path it approves is the one handed to the
  /// file system, so what is checked is exactly what is read.
  fn resolve(
    &self,
    path: &Path,
  ) -> Option<PathBuf> {
    let path = normalize(path);

    let allowed = path.starts_with(&self.root_dir)
      && path.is_absolute() == self.root_dir.is_absolute()
      && path.components().next() != Some(Component::ParentDir);

    allowed.then_some(path)
  }

  /// Refuse reads outside the served directory with the error `grass` expects
  /// for a missing file, so the import simply fails to resolve.
  fn guard(
    &self,
    path: &Path,
  ) -> io::Result<PathBuf> {
    self.resolve(path).ok_or_else(|| {
      io::Error::new(
        io::ErrorKind::NotFound,
        format!("{} is outside of the served directory", path.display()),
      )
    })
  }
}

impl grass::Fs for GrassFs {
  fn is_dir(
    &self,
    path: &std::path::Path,
  ) -> bool {
    self.resolve(path).is_some_and(|path| {
      self.tokio.block_on(async {
        match self.fs.metadata(&path).await {
          Ok(metadata) => metadata.is_dir(),
          Err(_) => false,
        }
      })
    })
  }

  fn is_file(
    &self,
    path: &std::path::Path,
  ) -> bool {
    self.resolve(path).is_some_and(|path| {
      self.tokio.block_on(async {
        match self.fs.metadata(&path).await {
          Ok(metadata) => metadata.is_file(),
          Err(_) => false,
        }
      })
    })
  }

  fn read(
    &self,
    path: &std::path::Path,
  ) -> std::io::Result<Vec<u8>> {
    let path = self.guard(path)?;
    self.tokio.block_on(self.fs.read(&path))
  }

  /// `grass` resolves relative imports against the path returned here. The
  /// file system's own canonical form can sit in a different space than
  /// `root_dir` (an embedded tree drops the leading `/`, a disk resolves a
  /// relative root against the working directory), which would put every
  /// import outside the served directory, so the lexical form is returned.
  fn canonicalize(
    &self,
    path: &Path,
  ) -> io::Result<PathBuf> {
    let path = self.guard(path)?;
    self.tokio.block_on(self.fs.metadata(&path))?;
    Ok(path)
  }
}

/// Lexically normalise a path. Leading `..` of a relative path are kept rather
/// than dropped, so a path that climbs out of a relative root cannot collapse
/// into one that appears to be inside it.
pub fn normalize(path: &Path) -> PathBuf {
  let mut normalized = PathBuf::new();

  for component in path.components() {
    match component {
      Component::CurDir => {}
      Component::ParentDir => match normalized.components().next_back() {
        Some(Component::Normal(_)) => {
          normalized.pop();
        }
        Some(Component::RootDir | Component::Prefix(_)) => {}
        _ => normalized.push(Component::ParentDir),
      },
      component => normalized.push(component),
    }
  }

  normalized
}
