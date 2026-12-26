//! Library and class-documentation queries against OMC, and the pure helpers around them.
//!
//! Every query prints explicit markers (`OMOLA_BEGIN key` / `OMOLA_END key`,
//! `OMOLA_CLASS\t...`) so the output can be parsed without guessing OMC's formatting.

use omola_core::{escape_modelica_string, validate_class_name, BackendError};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// A library to load into OMC (`loadModel`). `version: None` means "any installed version".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibrarySpec {
    pub name: String,
    pub version: Option<String>,
}

impl LibrarySpec {
    pub fn new(name: &str, version: Option<&str>) -> Self {
        Self {
            name: name.into(),
            version: version.map(Into::into),
        }
    }
}

/// Libraries loaded at start-up, like a default Modelica tool installation.
pub fn default_libraries() -> Vec<LibrarySpec> {
    vec![
        LibrarySpec::new("Modelica", Some("4.1.0")),
        LibrarySpec::new("ModelicaReference", None),
    ]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassEntry {
    pub qualified_name: String,
    pub restriction: String,
    pub comment: String,
}

impl ClassEntry {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn short_name(&self) -> &str {
        short_name(&self.qualified_name)
    }
}

pub fn short_name(qualified: &str) -> &str {
    qualified.rsplit('.').next().unwrap_or(qualified)
}

pub fn parent_name(qualified: &str) -> Option<&str> {
    qualified.rsplit_once('.').map(|(parent, _)| parent)
}

/// A loaded library: its index of classes in declaration order.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedLibrary {
    pub spec: LibrarySpec,
    pub version: String,
    /// `package.mo` (or single file) that defines the top-level class.
    pub source_file: PathBuf,
    /// All classes including the top-level one, in declaration order.
    pub classes: Vec<ClassEntry>,
    /// Qualified class name to index in `classes`.
    by_name: HashMap<String, usize>,
    /// Direct child indices for each class, preserving declaration order.
    children: Vec<Vec<usize>>,
}

impl LoadedLibrary {
    pub fn new(
        spec: LibrarySpec,
        version: String,
        source_file: PathBuf,
        classes: Vec<ClassEntry>,
    ) -> Self {
        let by_name: HashMap<_, _> = classes
            .iter()
            .enumerate()
            .map(|(i, class)| (class.qualified_name.clone(), i))
            .collect();
        let mut children = vec![Vec::new(); classes.len()];
        for (i, class) in classes.iter().enumerate() {
            if let Some(parent) = parent_name(&class.qualified_name) {
                if let Some(&parent_index) = by_name.get(parent) {
                    children[parent_index].push(i);
                }
            }
        }
        Self {
            spec,
            version,
            source_file,
            classes,
            by_name,
            children,
        }
    }

    pub fn root(&self) -> Option<&ClassEntry> {
        self.classes.first()
    }

    /// Direct children of `parent` in declaration order.
    pub fn children(&self, parent: &str) -> Vec<&ClassEntry> {
        self.children_iter(parent).collect()
    }

    pub fn class(&self, qualified: &str) -> Option<&ClassEntry> {
        self.by_name.get(qualified).map(|&i| &self.classes[i])
    }

    pub fn children_iter<'a>(&'a self, parent: &str) -> impl Iterator<Item = &'a ClassEntry> + 'a {
        let indices: &[usize] = self
            .by_name
            .get(parent)
            .map(|&i| self.children[i].as_slice())
            .unwrap_or_default();
        indices.iter().map(move |&i| &self.classes[i])
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn has_children(&self, parent: &str) -> bool {
        self.by_name
            .get(parent)
            .is_some_and(|&i| !self.children[i].is_empty())
    }
}

fn load_statement(spec: &LibrarySpec, flag: &str) -> Result<String, BackendError> {
    Ok(format!("{flag} := {};\n", load_expression(spec)?))
}

/// `loadModel(NAME)` or `loadModel(NAME, {"VERSION"})`, validated.
pub fn load_expression(spec: &LibrarySpec) -> Result<String, BackendError> {
    validate_class_name(&spec.name)?;
    Ok(match &spec.version {
        Some(version) => {
            omola_core::validate_library_pins(&[(spec.name.clone(), version.clone())])?;
            format!(
                "loadModel({}, {{\"{}\"}})",
                spec.name,
                escape_modelica_string(version)
            )
        }
        None => format!("loadModel({})", spec.name),
    })
}

/// Load one library and print its full class index.
pub fn library_index_script(spec: &LibrarySpec) -> Result<String, BackendError> {
    let name = &spec.name;
    let mut script = load_statement(spec, "omolaLoaded")?;
    script.push_str(&format!(
        r#"if not omolaLoaded then
  print("OMOLA_LOAD_FAILED\n" + getErrorString() + "\n");
else
  print("OMOLA_BEGIN source\n" + getSourceFile({name}) + "\nOMOLA_END source\n");
  print("OMOLA_BEGIN version\n" + getVersion({name}) + "\nOMOLA_END version\n");
  print("OMOLA_CLASS\t{name}\t" + getClassRestriction({name}) + "\t" + getClassComment({name}) + "\n");
  for omolaClass in getClassNames({name}, recursive=true, qualified=true, sort=false) loop
    print("OMOLA_CLASS\t" + typeNameString(omolaClass) + "\t" + getClassRestriction(omolaClass) + "\t" + getClassComment(omolaClass) + "\n");
  end for;
end if;
"#
    ));
    Ok(script)
}

/// Parse the output of [`library_index_script`].
pub fn parse_library_index(spec: &LibrarySpec, output: &str) -> Result<LoadedLibrary, String> {
    if let Some(at) = output.find("OMOLA_LOAD_FAILED") {
        let detail = output[at + "OMOLA_LOAD_FAILED".len()..].trim();
        return Err(format!(
            "could not load library {}{}: {}",
            spec.name,
            spec.version
                .as_deref()
                .map(|v| format!(" {v}"))
                .unwrap_or_default(),
            if detail.is_empty() {
                "not installed"
            } else {
                detail
            }
        ));
    }
    let sections = parse_sections(output);
    let source_file = sections
        .get("source")
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or("OMC did not report the library source file")?;
    // `getClassNames(recursive=true)` also returns the top-level class itself, which the
    // script prints separately before the loop. Keep the first occurrence (the explicit
    // one, which carries the root's own comment) and drop later duplicates, so class
    // counts and search results do not list the root twice.
    let mut seen = std::collections::HashSet::new();
    let classes: Vec<ClassEntry> = output
        .lines()
        .filter_map(|line| line.strip_prefix("OMOLA_CLASS\t"))
        .filter_map(|rest| {
            let mut parts = rest.splitn(3, '\t');
            let qualified_name = parts.next()?.trim().to_owned();
            let restriction = parts.next()?.trim().to_owned();
            let comment = parts.next().unwrap_or("").trim().to_owned();
            (!qualified_name.is_empty()).then_some(ClassEntry {
                qualified_name,
                restriction,
                comment,
            })
        })
        .filter(|c| seen.insert(c.qualified_name.clone()))
        .collect();
    if classes.first().map(|c| c.qualified_name.as_str()) != Some(spec.name.as_str()) {
        return Err(format!("OMC returned no class index for {}", spec.name));
    }
    Ok(LoadedLibrary::new(
        spec.clone(),
        sections
            .get("version")
            .map(|v| v.trim().to_owned())
            .unwrap_or_default(),
        source_file,
        classes,
    ))
}

/// Documentation of one class.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClassDoc {
    pub class: String,
    pub restriction: String,
    pub comment: String,
    pub info_html: String,
    pub revisions_html: String,
    /// Directory of the top-level library (or user file) for resolving `modelica://` URIs.
    pub roots: BTreeMap<String, PathBuf>,
    /// `experiment` annotation (or OMC defaults): start, stop, tolerance, intervals.
    pub experiment: Option<Experiment>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Experiment {
    pub start_time: f64,
    pub stop_time: f64,
    pub tolerance: f64,
    pub intervals: u32,
}

/// Parse `"0.0 3.0 1e-06 500"` printed by the class documentation script.
pub fn parse_experiment(text: &str) -> Option<Experiment> {
    let nums: Vec<f64> = text
        .split_whitespace()
        .map(|t| t.parse::<f64>())
        .collect::<Result<_, _>>()
        .ok()?;
    let [start_time, stop_time, tolerance, intervals] = nums[..] else {
        return None;
    };
    (stop_time.is_finite() && start_time.is_finite() && intervals >= 1.0).then_some(Experiment {
        start_time,
        stop_time,
        tolerance,
        intervals: intervals as u32,
    })
}

/// Script printing restriction, comment, and documentation of `class`.
pub fn class_doc_script_with_user_files(
    class: &str,
    libraries: &[LibrarySpec],
    user_files: &[PathBuf],
) -> Result<String, BackendError> {
    validate_class_name(class)?;
    let mut script = String::new();
    for (i, spec) in libraries.iter().enumerate() {
        script.push_str(&load_statement(spec, &format!("omolaLib{i}"))?);
    }
    append_user_files(&mut script, user_files);
    let top = class.split('.').next().unwrap_or(class);
    script.push_str(&format!(
        r#"print("OMOLA_BEGIN root\n" + getSourceFile({top}) + "\nOMOLA_END root\n");
print("OMOLA_BEGIN restriction\n" + getClassRestriction({class}) + "\nOMOLA_END restriction\n");
print("OMOLA_BEGIN comment\n" + getClassComment({class}) + "\nOMOLA_END comment\n");
(omolaStart, omolaStop, omolaTol, omolaIntervals, omolaInterval) := getSimulationOptions({class});
print("OMOLA_BEGIN experiment\n" + String(omolaStart) + " " + String(omolaStop) + " " + String(omolaTol) + " " + String(omolaIntervals) + "\nOMOLA_END experiment\n");
omolaDocs := getDocumentationAnnotation({class});
print("OMOLA_BEGIN info\n" + omolaDocs[1] + "\nOMOLA_END info\n");
print("OMOLA_BEGIN revisions\n" + omolaDocs[2] + "\nOMOLA_END revisions\n");
"#
    ));
    Ok(script)
}

pub fn parse_class_doc(class: &str, output: &str) -> Result<ClassDoc, String> {
    let sections = parse_sections(output);
    let restriction = sections
        .get("restriction")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    if restriction.is_empty() {
        let hint: String = output.lines().rev().take(6).collect::<Vec<_>>().join(" | ");
        return Err(format!("class {class} was not found ({hint})"));
    }
    let mut roots = BTreeMap::new();
    if let Some(source) = sections.get("root").map(|s| s.trim()) {
        if !source.is_empty() {
            let top = class.split('.').next().unwrap_or(class).to_owned();
            if let Some(dir) = Path::new(source).parent() {
                roots.insert(top, dir.to_path_buf());
            }
        }
    }
    Ok(ClassDoc {
        class: class.into(),
        restriction,
        comment: sections
            .get("comment")
            .map(|s| s.trim().to_owned())
            .unwrap_or_default(),
        info_html: sections.get("info").cloned().unwrap_or_default(),
        revisions_html: sections.get("revisions").cloned().unwrap_or_default(),
        roots,
        experiment: sections.get("experiment").and_then(|e| parse_experiment(e)),
    })
}

/// Script printing the Modelica text of `class` (`list`).
pub fn class_text_script(class: &str, libraries: &[LibrarySpec]) -> Result<String, BackendError> {
    validate_class_name(class)?;
    let mut script = String::new();
    for (i, spec) in libraries.iter().enumerate() {
        script.push_str(&load_statement(spec, &format!("omolaLib{i}"))?);
    }
    script.push_str(&format!(
        "print(\"OMOLA_BEGIN text\\n\" + list({class}) + \"\\nOMOLA_END text\\n\");\n"
    ));
    Ok(script)
}

/// Script printing `getModelInstance(CLASS)` as JSON (with the user file loaded when given).
#[cfg(test)]
pub fn instance_script(
    class: &str,
    libraries: &[LibrarySpec],
    user_file: Option<&Path>,
) -> Result<String, BackendError> {
    let files = user_file
        .into_iter()
        .map(Path::to_path_buf)
        .collect::<Vec<_>>();
    instance_script_with_user_files(class, libraries, &files)
}

pub fn instance_script_with_user_files(
    class: &str,
    libraries: &[LibrarySpec],
    user_files: &[PathBuf],
) -> Result<String, BackendError> {
    validate_class_name(class)?;
    let mut script = String::new();
    for (i, spec) in libraries.iter().enumerate() {
        script.push_str(&load_statement(spec, &format!("omolaLib{i}"))?);
    }
    append_user_files(&mut script, user_files);
    script.push_str(&format!(
        "print(\"OMOLA_BEGIN instance\\n\" + OpenModelica.Scripting.getModelInstance({class}, prettyPrint=true) + \"\\nOMOLA_END instance\\n\");\n"
    ));
    Ok(script)
}

/// Script printing `getModelInstanceAnnotation(CLASS, {"Icon"})` as JSON (G07).
///
/// Only the Icon annotation is asked for: the answer is a few KB instead of the ~75 KB of
/// a full `getModelInstance`, and OMC still nests the inherited annotations of the
/// `extends` chain into it (see `docs/omc-model-instance-json.md`).
#[cfg(test)]
pub fn icon_script(
    class: &str,
    libraries: &[LibrarySpec],
    user_file: Option<&Path>,
) -> Result<String, BackendError> {
    let files = user_file
        .into_iter()
        .map(Path::to_path_buf)
        .collect::<Vec<_>>();
    icon_script_with_user_files(class, libraries, &files)
}

pub fn icon_script_with_user_files(
    class: &str,
    libraries: &[LibrarySpec],
    user_files: &[PathBuf],
) -> Result<String, BackendError> {
    validate_class_name(class)?;
    let mut script = String::new();
    for (i, spec) in libraries.iter().enumerate() {
        script.push_str(&load_statement(spec, &format!("omolaLib{i}"))?);
    }
    append_user_files(&mut script, user_files);
    script.push_str(&format!(
        "print(\"OMOLA_BEGIN icon\\n\" + OpenModelica.Scripting.getModelInstanceAnnotation({class}, {{\"Icon\"}}) + \"\\nOMOLA_END icon\\n\");\n"
    ));
    Ok(script)
}

/// Script running `checkModel` on a class from loaded libraries and/or a user file.
#[cfg(test)]
pub fn check_script(
    class: &str,
    libraries: &[LibrarySpec],
    user_file: Option<&Path>,
) -> Result<String, BackendError> {
    let files = user_file
        .into_iter()
        .map(Path::to_path_buf)
        .collect::<Vec<_>>();
    check_script_with_user_files(class, libraries, &files)
}

pub fn check_script_with_user_files(
    class: &str,
    libraries: &[LibrarySpec],
    user_files: &[PathBuf],
) -> Result<String, BackendError> {
    validate_class_name(class)?;
    let mut script = String::new();
    for (i, spec) in libraries.iter().enumerate() {
        script.push_str(&load_statement(spec, &format!("omolaLib{i}"))?);
    }
    append_user_files(&mut script, user_files);
    script.push_str(&format!(
        "print(\"OMOLA_BEGIN check\\n\" + checkModel({class}) + \"\\nOMOLA_END check\\n\");\nprint(\"OMOLA_BEGIN errors\\n\" + getErrorString() + \"\\nOMOLA_END errors\\n\");\n"
    ));
    Ok(script)
}

/// Script for `Translate` (G46): build `class` in `work_dir` without running it.
///
/// `buildModel` returns `{"<executable>", "<init file>"}`; both are empty when the
/// translation or the C compilation failed, so the `build` section is empty on failure.
#[cfg(test)]
pub fn translate_script(
    class: &str,
    libraries: &[LibrarySpec],
    user_file: Option<&Path>,
    work_dir: &Path,
) -> Result<String, BackendError> {
    let files = user_file
        .into_iter()
        .map(Path::to_path_buf)
        .collect::<Vec<_>>();
    translate_script_with_user_files(class, libraries, &files, work_dir)
}

pub fn translate_script_with_user_files(
    class: &str,
    libraries: &[LibrarySpec],
    user_files: &[PathBuf],
    work_dir: &Path,
) -> Result<String, BackendError> {
    validate_class_name(class)?;
    let mut script = format!(
        "cd(\"{}\");\n",
        escape_modelica_string(&work_dir.to_string_lossy())
    );
    for (i, spec) in libraries.iter().enumerate() {
        script.push_str(&load_statement(spec, &format!("omolaLib{i}"))?);
        script.push_str(&format!("if not omolaLib{i} then print(\"Error: translation library {} could not be loaded\\n\"); end if;\n", spec.name));
    }
    append_user_files(&mut script, user_files);
    for spec in libraries {
        if let Some(version) = &spec.version {
            script.push_str(&format!("if getVersion({}) <> \"{}\" then print(\"Error: translation library {} did not load the requested version\\n\"); end if;\n", spec.name, escape_modelica_string(version), spec.name));
        }
    }
    script.push_str(&omola_core::translation_build_statement(class)?);
    Ok(script)
}

/// Load user documents as separate stored definitions. The final path is the queried
/// document and remains strict; earlier paths are best-effort dependencies so an
/// unrelated incomplete editor buffer cannot poison the query's diagnostics.
fn append_user_files(script: &mut String, files: &[PathBuf]) {
    if files.is_empty() {
        return;
    }
    for index in 0..files.len() {
        script.push_str(&format!("omolaSourceLoaded{index} := false;\n"));
    }
    // Dependencies can be presented in any order. Retry failures while a pass loads
    // something; successful files are skipped on later passes.
    script.push_str("omolaSourceProgress := true;\nwhile omolaSourceProgress loop\nomolaSourceProgress := false;\n");
    for (index, file) in files.iter().enumerate() {
        script.push_str(&format!(
            "if not omolaSourceLoaded{index} then\nclearMessages();\nomolaSourceLoaded{index} := loadFile(\"{}\");\nif omolaSourceLoaded{index} then omolaSourceProgress := true; else clearMessages(); end if;\nend if;\n",
            escape_modelica_string(&file.to_string_lossy())
        ));
    }
    script.push_str("end while;\n");
    let last = files.len() - 1;
    script.push_str(&format!(
        "if not omolaSourceLoaded{last} then\nclearMessages();\nomolaUser := loadFile(\"{}\");\nif not omolaUser then print(getErrorString()); exit(1); end if;\nend if;\n",
        escape_modelica_string(&files[last].to_string_lossy())
    ));
}

/// Collect `OMOLA_BEGIN key` ... `OMOLA_END key` blocks (first occurrence of each key).
pub fn parse_sections(output: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut rest = output;
    while let Some(start) = rest.find("OMOLA_BEGIN ") {
        let after = &rest[start + "OMOLA_BEGIN ".len()..];
        let Some(eol) = after.find('\n') else { break };
        let key = after[..eol].trim().to_owned();
        let body_start = &after[eol + 1..];
        let end_marker = format!("OMOLA_END {key}");
        let Some(end) = body_start.find(&end_marker) else {
            break;
        };
        let body = body_start[..end]
            .strip_suffix('\n')
            .unwrap_or(&body_start[..end]);
        out.entry(key).or_insert_with(|| body.to_owned());
        rest = &body_start[end + end_marker.len()..];
    }
    out
}

/// What a documentation link points to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// `modelica:/A.B.C` or legacy `modelica://A.B.C` without a path: another class.
    Class(String),
    /// A local file (resource inside a library, or `file://`).
    File(PathBuf),
    /// `http(s)://` and `mailto:`; opened in the system browser.
    External(String),
    Unsupported(String),
}

/// Resolve an `href`/`src` from the documentation of a class.
///
/// `modelica://Pkg.Sub/rel/path` maps to `<root of Pkg>/Sub/rel/path` (directory-structured
/// packages, as in the Modelica Standard Library). Relative paths resolve against the root
/// of the class's top-level package.
pub fn resolve_link(
    href: &str,
    current_class: &str,
    roots: &BTreeMap<String, PathBuf>,
) -> LinkTarget {
    let href = href.trim();
    let lower = href.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
    {
        return LinkTarget::External(href.into());
    }
    if let Some(path) = href.strip_prefix("file://") {
        return LinkTarget::File(PathBuf::from(path));
    }
    // Modelica 3.7 uses modelica:/; retain the older modelica:// convention.
    if lower.starts_with("modelica:/") {
        let scheme_len = if lower.starts_with("modelica://") {
            "modelica://".len()
        } else {
            "modelica:/".len()
        };
        return resolve_modelica_link(&href[scheme_len..], roots)
            .unwrap_or_else(|| LinkTarget::Unsupported(href.into()));
    }
    if href.contains("://") {
        return LinkTarget::Unsupported(href.into());
    }
    let top = current_class.split('.').next().unwrap_or(current_class);
    match roots.get(top) {
        Some(root) => LinkTarget::File(root.join(href)),
        None => LinkTarget::Unsupported(href.into()),
    }
}

/// Decode one URI component exactly once as UTF-8. Raw UTF-8 and spaces are
/// retained for older Modelica documentation which used literal file names.
fn decode_uri_component(component: &str) -> Option<String> {
    let mut result = Vec::with_capacity(component.len());
    let bytes = component.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
            let high = hex(*bytes.get(i + 1)?)?;
            let low = hex(*bytes.get(i + 2)?)?;
            result.push(high * 16 + low);
            i += 3;
        } else {
            result.push(bytes[i]);
            i += 1;
        }
    }
    let decoded = String::from_utf8(result).ok()?;
    (!decoded.chars().any(char::is_control)).then_some(decoded)
}

/// A decoded resource segment must remain one relative file name. Never
/// reinterpret escaped separators, Windows path prefixes or parent components.
fn resource_segment(raw: &str) -> Option<String> {
    let decoded = decode_uri_component(raw)?;
    if decoded.contains(['/', '\\']) {
        return None;
    }
    let mut parts = Path::new(&decoded).components();
    if matches!(parts.next(), Some(std::path::Component::Normal(_))) && parts.next().is_none() {
        Some(decoded)
    } else {
        None
    }
}

fn resolve_modelica_link(rest: &str, roots: &BTreeMap<String, PathBuf>) -> Option<LinkTarget> {
    // Raw URI metadata is not part of the resource name. A literal '#'/'?'
    // in a file name must be escaped as %23/%3F and is decoded later.
    let rest = rest.split(['#', '?']).next()?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    if host.is_empty() {
        return None;
    }
    if path.is_empty() {
        let class = decode_uri_component(host)?;
        if class.contains(['/', '\\']) || class.is_empty() {
            return None;
        }
        return Some(LinkTarget::Class(class));
    }

    let mut package = host.split('.');
    let top = resource_segment(package.next()?)?;
    let root = roots.get(&top)?;
    let mut file = root.clone();
    for segment in package {
        file.push(resource_segment(segment)?);
    }
    for segment in path
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
    {
        file.push(resource_segment(segment)?);
    }
    resource_within_root(root, &file).then_some(LinkTarget::File(file))
}

/// Keep historical lexical resolution of missing resources, but refuse existing
/// symlinks/ancestors that resolve outside the package's actual root. A package
/// root may itself be a symlink (e.g. an installed library alias).
fn resource_within_root(root: &Path, file: &Path) -> bool {
    use std::io::ErrorKind;
    let canonical_root = match root.canonicalize() {
        Ok(root) => root,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            // A missing library is normally shown as a missing resource. A
            // dangling symlink, however, is not a trustworthy library root.
            return matches!(root.symlink_metadata(), Err(error) if error.kind() == ErrorKind::NotFound);
        }
        Err(_) => return false,
    };
    // If the final target is absent, check the nearest existing ancestor so a
    // symlink pointing outside cannot be used even for a not-yet-existing file.
    for ancestor in file.ancestors() {
        match ancestor.symlink_metadata() {
            Ok(_) => {
                return ancestor
                    .canonicalize()
                    .is_ok_and(|resolved| resolved.starts_with(&canonical_root));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(_) => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msl() -> LibrarySpec {
        LibrarySpec::new("Modelica", Some("4.1.0"))
    }

    fn class(name: &str) -> ClassEntry {
        ClassEntry {
            qualified_name: name.into(),
            restriction: "package".into(),
            comment: String::new(),
        }
    }

    #[test]
    fn loaded_library_indexes_classes_and_ordered_children() {
        let lib = LoadedLibrary::new(
            msl(),
            "4.1.0".into(),
            PathBuf::from("/lib/Modelica/package.mo"),
            [
                "Modelica",
                "Modelica.Blocks",
                "Modelica.UsersGuide",
                "Modelica.Blocks.Basic",
                "Modelica.Blocks.Continuous",
                "Orphan.Parent.Child",
            ]
            .into_iter()
            .map(class)
            .collect(),
        );

        assert_eq!(
            lib.class("Modelica.Blocks").unwrap().qualified_name,
            "Modelica.Blocks"
        );
        assert!(lib.class("Modelica.Missing").is_none());
        let children: Vec<_> = lib
            .children("Modelica")
            .into_iter()
            .map(|c| c.qualified_name.as_str())
            .collect();
        assert_eq!(children, ["Modelica.Blocks", "Modelica.UsersGuide"]);
        let iterated: Vec<_> = lib
            .children_iter("Modelica.Blocks")
            .map(|c| c.qualified_name.as_str())
            .collect();
        assert_eq!(
            iterated,
            ["Modelica.Blocks.Basic", "Modelica.Blocks.Continuous"]
        );
        assert!(lib.has_children("Modelica"));
        assert!(lib.has_children("Modelica.Blocks"));
        assert!(!lib.has_children("Modelica.UsersGuide"));
        assert!(lib.children("Missing").is_empty());
        assert!(!lib.has_children("Missing"));
        assert!(lib.children("Orphan.Parent").is_empty());
    }

    #[test]
    fn index_script_validates_and_mentions_markers() {
        let script = library_index_script(&msl()).unwrap();
        assert!(script.contains("loadModel(Modelica, {\"4.1.0\"})"));
        assert!(script.contains("OMOLA_CLASS"));
        assert!(library_index_script(&LibrarySpec::new("A\"); system(\"x", None)).is_err());
        assert!(library_index_script(&LibrarySpec::new("Modelica", Some("1\"}"))).is_err());
        let any = library_index_script(&LibrarySpec::new("ModelicaReference", None)).unwrap();
        assert!(any.contains("loadModel(ModelicaReference);"));
    }

    #[test]
    fn parses_index_ignoring_noise() {
        let output = "\"/tmp/x/\"\ntrue\nOMOLA_BEGIN source\n/lib/Modelica 4.1.0/package.mo\nOMOLA_END source\nOMOLA_BEGIN version\n4.1.0\nOMOLA_END version\nOMOLA_CLASS\tModelica\tpackage\tModelica Standard Library\nOMOLA_CLASS\tModelica.UsersGuide\tpackage\tUser's Guide\nOMOLA_CLASS\tModelica.Blocks\tpackage\tLibrary of basic input/output control blocks\nOMOLA_CLASS\tModelica.Blocks.Continuous\tpackage\t\n";
        let lib = parse_library_index(&msl(), output).unwrap();
        assert_eq!(lib.version, "4.1.0");
        assert_eq!(
            lib.source_file,
            PathBuf::from("/lib/Modelica 4.1.0/package.mo")
        );
        assert_eq!(lib.classes.len(), 4);
        let children: Vec<_> = lib
            .children("Modelica")
            .iter()
            .map(|c| c.short_name().to_owned())
            .collect();
        assert_eq!(children, ["UsersGuide", "Blocks"]);
        assert!(lib.has_children("Modelica.Blocks"));
        assert!(!lib.has_children("Modelica.UsersGuide"));
        assert_eq!(lib.class("Modelica.Blocks.Continuous").unwrap().comment, "");
    }

    #[test]
    fn duplicate_root_class_is_listed_once() {
        // `getClassNames(recursive=true)` returns the top-level class too, so real OMC output
        // contains the root twice: once from the explicit print, once from the loop.
        let output = "OMOLA_BEGIN source\n/lib/Modelica 4.1.0/package.mo\nOMOLA_END source\nOMOLA_BEGIN version\n4.1.0\nOMOLA_END version\nOMOLA_CLASS\tModelica\tpackage\tModelica Standard Library\nOMOLA_CLASS\tModelica\tpackage\tModelica Standard Library\nOMOLA_CLASS\tModelica.Blocks\tpackage\tLibrary of basic input/output control blocks\n";
        let lib = parse_library_index(&msl(), output).unwrap();
        assert_eq!(lib.classes.len(), 2);
        assert_eq!(
            lib.classes
                .iter()
                .filter(|c| c.qualified_name == "Modelica")
                .count(),
            1
        );
        assert_eq!(lib.children("Modelica").len(), 1);
    }

    #[test]
    fn reports_missing_library() {
        let err =
            parse_library_index(&msl(), "OMOLA_LOAD_FAILED\nError: no such library\n").unwrap_err();
        assert!(err.contains("Modelica 4.1.0"), "{err}");
    }

    #[test]
    fn instance_query_uses_the_openmodelica_scripting_namespace() {
        let script = instance_script("Modelica.Blocks.Examples.BouncingBall", &[], None).unwrap();
        assert!(script.contains("OpenModelica.Scripting.getModelInstance("));
        assert!(script.contains("prettyPrint=true"));
    }

    #[test]
    fn sections_keep_inner_text_verbatim() {
        let s = parse_sections("x\nOMOLA_BEGIN info\n<p>Error: a\n\"b\"</p>\nOMOLA_END info\nOMOLA_BEGIN comment\n\nOMOLA_END comment\n");
        assert_eq!(s["info"], "<p>Error: a\n\"b\"</p>");
        assert_eq!(s["comment"], "");
    }

    #[test]
    fn icon_script_asks_for_the_icon_annotation_only() {
        let script = icon_script("Modelica.Blocks.Continuous.FirstOrder", &[msl()], None).unwrap();
        assert!(script.contains("loadModel(Modelica, {\"4.1.0\"})"));
        assert!(script.contains(
            "OpenModelica.Scripting.getModelInstanceAnnotation(Modelica.Blocks.Continuous.FirstOrder, {\"Icon\"})"
        ));
        assert!(script.contains("OMOLA_BEGIN icon"));
        // The user file is loaded after the libraries, like the other scripts.
        let with_file = icon_script("M", &[], Some(Path::new("/tmp/M.mo"))).unwrap();
        assert!(with_file.contains("loadFile(\"/tmp/M.mo\")"));
        assert!(icon_script("A\"); system(\"x", &[], None).is_err());
    }

    #[test]
    fn user_documents_are_loaded_separately_and_primary_is_last() {
        let script = check_script_with_user_files(
            "P.Main",
            &[],
            &[
                PathBuf::from("/tmp/P/Helper.mo"),
                PathBuf::from("/tmp/P/Main.mo"),
            ],
        )
        .unwrap();
        let helper = script.find("loadFile(\"/tmp/P/Helper.mo\")").unwrap();
        let main = script.find("loadFile(\"/tmp/P/Main.mo\")").unwrap();
        let query = script.find("checkModel(P.Main)").unwrap();
        assert!(helper < main && main < query);
        assert!(script[helper..main].contains("clearMessages();"));
        assert!(script[main..query].contains("if not omolaSourceLoaded1 then"));
        assert_eq!(script.matches("loadFile(\"/tmp/P/Helper.mo\")").count(), 1);
        assert_eq!(script.matches("loadFile(\"/tmp/P/Main.mo\")").count(), 2);
        assert!(script.contains("while omolaSourceProgress loop"));
    }

    #[test]
    fn class_doc_parses_and_records_root() {
        let out = "OMOLA_BEGIN root\n/msl/Modelica/package.mo\nOMOLA_END root\nOMOLA_BEGIN restriction\npackage\nOMOLA_END restriction\nOMOLA_BEGIN comment\nModelica Standard Library\nOMOLA_END comment\nOMOLA_BEGIN info\n<html><p>x</p></html>\nOMOLA_END info\nOMOLA_BEGIN revisions\n\nOMOLA_END revisions\n";
        let doc = parse_class_doc("Modelica", out).unwrap();
        assert_eq!(doc.comment, "Modelica Standard Library");
        assert_eq!(doc.roots["Modelica"], PathBuf::from("/msl/Modelica"));
        assert!(
            parse_class_doc("Nope", "OMOLA_BEGIN restriction\n\nOMOLA_END restriction\n").is_err()
        );
    }

    #[test]
    fn experiment_parsing() {
        let e = parse_experiment("0.0 10.0 1e-06 500").unwrap();
        assert_eq!(e.stop_time, 10.0);
        assert_eq!(e.intervals, 500);
        assert!(parse_experiment("0 1 2").is_none());
        assert!(parse_experiment("a b c d").is_none());
    }

    #[test]
    fn check_and_text_scripts_validate_names() {
        assert!(check_script("A;B", &[], None).is_err());
        assert!(class_text_script("Modelica.Blocks", &[msl()])
            .unwrap()
            .contains("list(Modelica.Blocks)"));
    }

    #[test]
    fn resolves_links() {
        let mut roots = BTreeMap::new();
        roots.insert("Modelica".to_owned(), PathBuf::from("/msl/Modelica"));
        assert_eq!(
            resolve_link(
                "modelica://Modelica/Resources/Images/a.png",
                "Modelica",
                &roots
            ),
            LinkTarget::File(PathBuf::from("/msl/Modelica/Resources/Images/a.png"))
        );
        assert_eq!(
            resolve_link(
                "modelica://Modelica.Blocks/Resources/b.svg",
                "Modelica",
                &roots
            ),
            LinkTarget::File(PathBuf::from("/msl/Modelica/Blocks/Resources/b.svg"))
        );
        assert_eq!(
            resolve_link(
                "modelica://Modelica.UsersGuide.Overview",
                "Modelica",
                &roots
            ),
            LinkTarget::Class("Modelica.UsersGuide.Overview".into())
        );
        assert_eq!(
            resolve_link("https://www.Modelica.org", "Modelica", &roots),
            LinkTarget::External("https://www.Modelica.org".into())
        );
        assert!(matches!(
            resolve_link("modelica://Other/x.png", "Modelica", &roots),
            LinkTarget::Unsupported(_)
        ));
    }

    #[test]
    fn translate_script_builds_in_the_work_directory() {
        let script = translate_script(
            "Demo.M",
            &[],
            Some(Path::new("/tmp/run/Demo_M.mo")),
            Path::new("/tmp/run/build"),
        )
        .unwrap();
        let cd = script.find("cd(\"/tmp/run/build\");").expect("cd first");
        let load = script
            .find("loadFile(\"/tmp/run/Demo_M.mo\")")
            .expect("load");
        let build = script
            .find("omolaTranslate := buildModel(Demo.M);")
            .expect("build");
        assert!(cd < load && load < build, "{script}");
        assert!(
            script.contains("OMOLA_TRANSLATE_EXECUTABLE:")
                && script.contains("OMOLA_TRANSLATE_INIT:")
        );
        assert!(
            !script.contains("simulate("),
            "Translate must not run the model"
        );
        assert!(translate_script("bad name;", &[], None, Path::new("/tmp")).is_err());
    }
}

#[cfg(test)]
pub(crate) mod modelica_uri_regression {
    use super::*;
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };

    pub(crate) struct Fixture(pub(crate) PathBuf);
    impl Fixture {
        pub(crate) fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            loop {
                let path = std::env::temp_dir().join(format!(
                    "omola-uri-test-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("{error}"),
                }
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn relocated_unicode_resource_resolves_in_both_modelica_uri_forms() {
        let fixture = Fixture::new();
        let original = fixture.0.join("original").join("Demo");
        fs::create_dir_all(original.join("Resources")).unwrap();
        fs::write(original.join("Resources/測定 データ.png"), b"image data").unwrap();
        fs::write(original.join("Resources/literal%20#name.png"), b"literal").unwrap();
        let moved = fixture.0.join("移動 project").join("Demo");
        fs::create_dir_all(moved.parent().unwrap()).unwrap();
        fs::rename(&original, &moved).unwrap();
        let roots = BTreeMap::from([("Demo".into(), moved.clone())]);
        for uri in [
            "modelica://Demo/Resources/測定 データ.png",
            "modelica://Demo/Resources/%E6%B8%AC%E5%AE%9A%20%E3%83%87%E3%83%BC%E3%82%BF.png",
            "modelica:/Demo/Resources/%e6%b8%ac%e5%ae%9a%20%e3%83%87%e3%83%bc%e3%82%bf.png",
            "MODELICA:/Demo/Resources/測定%20データ.png#info",
        ] {
            let expected = moved.join("Resources/測定 データ.png");
            let actual = resolve_link(uri, "Demo.Example", &roots);
            assert_eq!(actual, LinkTarget::File(expected.clone()), "{uri}");
            assert_eq!(fs::read(expected).unwrap(), b"image data");
        }
        assert_eq!(
            resolve_link(
                "modelica:/Demo/Resources/literal%2520%23name.png?query#info",
                "Demo.Example",
                &roots
            ),
            LinkTarget::File(moved.join("Resources/literal%20#name.png"))
        );
    }

    #[test]
    fn invalid_modelica_resource_segments_cannot_escape_package() {
        let roots = BTreeMap::from([("Demo".into(), PathBuf::from("root/Demo"))]);
        for uri in [
            "modelica://Demo/Resources/bad%",
            "modelica://Demo/Resources/bad%2",
            "modelica://Demo/Resources/%zz",
            "modelica://Demo/Resources/%FF",
            "modelica://Demo/Resources/%00",
            "modelica://Demo/../outside",
            "modelica:/Demo/%2e%2e/outside",
            "modelica:/Demo/%2fetc/passwd",
            "modelica:/Demo/Resources/a%5cb.png",
            "modelica://Demo.%2e%2e/outside",
            "modelica:///Demo/Resources/a.png",
        ] {
            assert_eq!(
                resolve_link(uri, "Demo.Example", &roots),
                LinkTarget::Unsupported(uri.into()),
                "{uri}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn existing_and_missing_targets_below_symlink_cannot_escape_package() {
        use std::os::unix::fs::symlink;
        let fixture = Fixture::new();
        let root = fixture.0.join("Demo");
        let outside = fixture.0.join("outside");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret.png"), b"outside").unwrap();
        symlink(&outside, root.join("escape")).unwrap();
        symlink(outside.join("not-there"), root.join("dangling")).unwrap();
        fs::create_dir(root.join("Resources")).unwrap();
        symlink(root.join("Resources"), root.join("alias")).unwrap();
        let roots = BTreeMap::from([("Demo".into(), root.clone())]);
        for uri in [
            "modelica:/Demo/escape/secret.png",
            "modelica:/Demo/escape/missing.png",
            "modelica:/Demo/dangling",
        ] {
            assert_eq!(
                resolve_link(uri, "Demo.Example", &roots),
                LinkTarget::Unsupported(uri.into())
            );
        }
        assert_eq!(
            resolve_link("modelica:/Demo/alias/missing.png", "Demo.Example", &roots),
            LinkTarget::File(root.join("alias/missing.png"))
        );
    }

    #[test]
    fn modelica_classes_and_non_modelica_links_keep_existing_routes() {
        let root = PathBuf::from("root/Demo");
        let roots = BTreeMap::from([("Demo".into(), root.clone())]);
        for uri in [
            "modelica:/Demo.Example#info",
            "modelica://Demo.Example#diagram",
        ] {
            assert_eq!(
                resolve_link(uri, "Demo.Example", &roots),
                LinkTarget::Class("Demo.Example".into())
            );
        }
        assert_eq!(
            resolve_link(
                "modelica:/Demo.Sub/Resources/image.png",
                "Demo.Example",
                &roots
            ),
            LinkTarget::File(root.join("Sub/Resources/image.png"))
        );
        for uri in ["https://example.test/a%20b", "mailto:a@example.test"] {
            assert_eq!(
                resolve_link(uri, "Demo.Example", &roots),
                LinkTarget::External(uri.into())
            );
        }
        assert_eq!(
            resolve_link("literal%20.png", "Demo.Example", &roots),
            LinkTarget::File(root.join("literal%20.png"))
        );
        assert_eq!(
            resolve_link("file:///tmp/literal%20.png", "Demo.Example", &roots),
            LinkTarget::File(PathBuf::from("/tmp/literal%20.png"))
        );
    }
}
