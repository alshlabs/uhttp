use std::io;
use std::path::Path;

use grass::Fs;
use grass::Options;
use grass::OutputStyle;

use crate::file_server::transpile::scss::fs::GrassFs;
use crate::file_server::transpile::scss::fs::normalize;

/// Files a stylesheet can reference without naming the extension.
const PARTIAL_EXTENSIONS: [&str; 2] = ["scss", "sass"];

pub fn transpile(
  fs: &GrassFs,
  path: &Path,
  kind: &str,
  output_style: OutputStyle,
) -> crate::Result<String> {
  let source_path = match kind {
    "scss" | "sass" => path,
    _ => {
      return Err(io::Error::new(io::ErrorKind::InvalidInput, "Got an invalid file type").into());
    }
  };

  let mut options = Options::default()
    .fs(fs)
    .style(output_style)
    .load_path(path.parent().unwrap_or(Path::new(".")));

  if kind == "sass" {
    options = options.input_syntax(grass::InputSyntax::Sass);
  }

  let code =
    grass::from_path(source_path, &options).map_err(|error| io::Error::other(error.to_string()))?;

  Ok(code)
}

/// Resolve `@import`/`@use` references that name a stylesheet without its
/// extension. The left hand side is the text as written, the right hand side
/// the path to request in its place.
pub fn candidates(
  fs: &GrassFs,
  source: &str,
  source_path: &Path,
  root_dir: &Path,
) -> Vec<(String, String)> {
  let mut candidates = Vec::new();
  let dir = source_path.parent().unwrap_or(Path::new("."));

  for specifier in specifiers(source) {
    let Some(target) = find_in(fs, dir, &specifier) else {
      continue;
    };

    // The URL has to be rooted at the served directory, the file that wrote
    // the reference is not the directory the request is made from.
    if let Some(url_path) = normalize(&target)
      .strip_prefix(normalize(root_dir))
      .ok()
      .map(|path| path.to_string_lossy().replace('\\', "/"))
      && url_path != specifier
    {
      candidates.push((specifier.clone(), format!("/{}", url_path)));
    }
  }

  candidates
}

/// Find the file a specifier names inside a single directory, preferring the
/// partial form sass itself does, and stopping at one match per specifier.
fn find_in(
  fs: &GrassFs,
  dir: &Path,
  specifier: &str,
) -> Option<std::path::PathBuf> {
  let path = dir.join(specifier);
  let partial = match path.file_name().and_then(|value| value.to_str()) {
    Some(name) => path.with_file_name(format!("_{}", name)),
    None => path.clone(),
  };

  for candidate in [&path, &partial] {
    if candidate.extension().is_some() {
      if fs.is_file(candidate) {
        return Some(candidate.clone());
      }

      continue;
    }

    for extension in PARTIAL_EXTENSIONS {
      let candidate = candidate.with_extension(extension);

      if fs.is_file(&candidate) {
        return Some(candidate);
      }
    }
  }

  None
}

/// The specifiers of every `@import` and `@use` in a stylesheet.
fn specifiers(source: &str) -> Vec<String> {
  let mut specifiers = Vec::new();

  for line in source.lines() {
    let line = line.trim_start();

    let rest = if let Some(rest) = line.strip_prefix("@use") {
      rest
    } else if let Some(rest) = line.strip_prefix("@import") {
      rest
    } else {
      continue;
    };

    if !rest.starts_with(char::is_whitespace) {
      continue;
    }

    for part in rest.split(',') {
      let part = part.trim();

      for quote in ['"', '\''] {
        let Some(start) = part.find(quote) else {
          continue;
        };

        let Some(end) = part[start + 1..].find(quote) else {
          continue;
        };

        let specifier = part[start + 1..start + 1 + end].to_string();

        if !specifier.is_empty() {
          specifiers.push(specifier);
        }

        break;
      }
    }
  }

  specifiers
}

#[cfg(all(test, feature = "file_server_include_dir"))]
mod tests {
  use std::sync::Arc;

  use dyn_fs::asynch::AsyncFileSystem;
  use dyn_fs::asynch::AsyncIncludeDirFileSystem;
  use include_dir::Dir;
  use include_dir::DirEntry;
  use include_dir::File;

  use super::*;

  static STATIC_DIR: Dir<'static> = Dir::new(
    "",
    &[
      DirEntry::File(File::new(
        "style.scss",
        b"@import \"./components/app-layout.scss\";\n@import \"theme\";\n",
      )),
      DirEntry::File(File::new(
        "escape.scss",
        b"@import \"../web/secret.scss\";\n",
      )),
      DirEntry::File(File::new("_theme.scss", b".theme { color: red; }\n")),
      DirEntry::Dir(Dir::new(
        "components",
        &[DirEntry::File(File::new(
          "components/app-layout.scss",
          b".app-layout { display: grid; }\n",
        ))],
      )),
      DirEntry::Dir(Dir::new(
        "web",
        &[
          DirEntry::File(File::new(
            "web/style.scss",
            b"@import \"../secret.scss\";\n",
          )),
          DirEntry::File(File::new(
            "web/absolute.scss",
            b"@import \"/secret.scss\";\n",
          )),
          DirEntry::File(File::new("web/secret.scss", b".web { color: blue; }\n")),
        ],
      )),
      DirEntry::File(File::new("secret.scss", b".secret { color: red; }\n")),
    ],
  );

  fn compile(
    root_dir: &str,
    path: &str,
  ) -> crate::Result<String> {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let file_system: Arc<dyn AsyncFileSystem> = AsyncIncludeDirFileSystem::new(STATIC_DIR.clone());
    let fs = GrassFs::new(&file_system, Path::new(root_dir), runtime.handle().clone());

    transpile(
      &fs,
      &Path::new(root_dir).join(path),
      "scss",
      OutputStyle::Expanded,
    )
  }

  #[test]
  fn imports_resolve_in_an_embedded_tree() {
    let code = compile("/", "style.scss").expect("the stylesheet compiles");

    assert!(code.contains(".app-layout"), "{code}");
    assert!(code.contains(".theme"), "{code}");
  }

  #[test]
  fn imports_resolve_against_a_relative_root() {
    let code = compile(".", "style.scss").expect("the stylesheet compiles");

    assert!(code.contains(".app-layout"), "{code}");
  }

  #[test]
  fn imports_cannot_leave_the_served_directory() {
    for (root_dir, path) in [
      ("/web", "style.scss"),
      ("/web", "absolute.scss"),
      ("web", "style.scss"),
      ("web", "absolute.scss"),
    ] {
      let result = compile(root_dir, path);

      assert!(result.is_err(), "{root_dir} {path} compiled: {result:?}");
    }
  }

  #[test]
  fn imports_may_climb_back_into_the_served_directory() {
    let code = compile("/web", "../escape.scss");

    assert!(code.is_err(), "{code:?}");

    let code = compile("/", "escape.scss").expect("the stylesheet compiles");

    assert!(code.contains(".web"), "{code}");
  }

  #[test]
  fn normalize_keeps_relative_parent_components() {
    for (path, expected) in [
      ("/a/./b/../c", "/a/c"),
      ("/../a", "/a"),
      ("./a", "a"),
      (".", ""),
      ("a/../../b", "../b"),
      ("../../a", "../../a"),
    ] {
      assert_eq!(normalize(Path::new(path)), Path::new(expected), "{path}");
    }
  }
}
