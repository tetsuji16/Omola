use omola_core::{BackendError, Omc};
use serde::Serialize;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use zip::ZipArchive;

#[derive(Serialize)]
struct FmuMetadata {
    schema_version: u32,
    fmi_version: String,
    fmu_type: String,
    model: String,
    class: String,
    omc_version: String,
    platform: String,
    build_options: Vec<String>,
    exported_at_unix_ms: u128,
}

#[derive(Serialize)]
struct ImportMetadata {
    schema_version: u32,
    fmi_version: String,
    source_fmu: String,
    generated_model: String,
    omc_version: String,
    limitation: String,
    imported_at_unix_ms: u128,
}

pub fn run(args: &[String]) -> Result<String, BackendError> {
    match args.first().map(String::as_str) {
        Some("capabilities") if args.len() == 1 => capabilities(),
        Some("export") => export(&args[1..]),
        Some("import") => import(&args[1..]),
        Some("validate") if args.len() == 2 => validate(Path::new(&args[1])),
        _ => Err(usage()),
    }
}

fn capabilities() -> Result<String, BackendError> {
    let omc = Omc::discover()?;
    let version = omc.version()?;
    let profile = capability_profile(&version);
    Ok(format!(
        "OMC: {version}\nCapability source: OpenModelica User's Guide 1.27.1 ({profile})\nExport (documented): FMI 1.0 Model Exchange; FMI 2.0.4 Model Exchange and Co-Simulation (OMC selector: 2.0)\nImport (documented): FMI 2.0 Model Exchange wrapper into Modelica; experimental and subject to non-standard Modelica flag\nLive capability probing: unavailable\nDymola parity: not implied by FMI support\n"
    ))
}

fn capability_profile(version: &str) -> &'static str {
    if version.contains("1.27.1") {
        "matches the pinned 1.27.1 user-guide profile"
    } else {
        "differs from the pinned 1.27.1 documentation profile; live FMI probing is unavailable"
    }
}

fn import(args: &[String]) -> Result<String, BackendError> {
    let mut file = None;
    let mut output_dir = None;
    let mut index = 0;
    while index < args.len() {
        let key = &args[index];
        let value = args.get(index + 1).ok_or_else(usage)?;
        let slot = match key.as_str() {
            "--file" => &mut file,
            "--output-dir" => &mut output_dir,
            _ => return Err(usage()),
        };
        if slot.replace(value.clone()).is_some() {
            return Err(BackendError::InvalidInput(format!(
                "duplicate FMI import option {key}"
            )));
        }
        index += 2;
    }
    let source = PathBuf::from(file.ok_or_else(usage)?);
    let output_dir = PathBuf::from(output_dir.ok_or_else(usage)?);
    let report = validate_fmu(&source)?;
    if report.fmi_version != "2.0" || !report.interfaces.iter().any(|i| i == "Model Exchange") {
        return Err(BackendError::InvalidInput(
            "OMC 1.27.1 import path is documented only for FMI 2.0 Model Exchange FMUs".into(),
        ));
    }
    let omc = Omc::discover()?;
    let result = omc.import_fmu(&source, &output_dir)?;
    let wrapper = result
        .result_file
        .as_ref()
        .expect("import sets generated model");
    let metadata_path = output_dir.join("omola-import.json");
    let metadata = ImportMetadata {
        schema_version: 1,
        fmi_version: report.fmi_version.clone(),
        source_fmu: source
            .canonicalize()
            .unwrap_or(source)
            .display()
            .to_string(),
        generated_model: wrapper.display().to_string(),
        omc_version: result.omc_version.clone(),
        limitation: "OMC FMI import is experimental and wraps FMI 2.0 Model Exchange as non-standard Modelica; no Omola FMI runtime or behavioral-equivalence check is performed".into(),
        imported_at_unix_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    };
    let bytes = serde_json::to_vec_pretty(&metadata).map_err(|error| {
        BackendError::InvalidInput(format!("invalid FMI import metadata: {error}"))
    })?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&metadata_path)
        .map_err(|error| {
            BackendError::InvalidInput(format!(
                "could not create FMI import metadata {}: {error}",
                metadata_path.display()
            ))
        })?;
    file.write_all(&bytes)?;
    file.write_all(b"\n")?;
    Ok(format!(
        "Imported FMI {} Model Exchange to {}\nGenerated Modelica wrapper: {}\nMetadata: {}\nLimitation: {}\n",
        report.fmi_version,
        output_dir.display(),
        wrapper.display(),
        metadata_path.display(),
        metadata.limitation
    ))
}

fn export(args: &[String]) -> Result<String, BackendError> {
    let mut model = None;
    let mut class = None;
    let mut version = None;
    let mut fmu_type = None;
    let mut output = None;
    let mut index = 0;
    while index < args.len() {
        let key = &args[index];
        let value = args.get(index + 1).ok_or_else(usage)?;
        let slot = match key.as_str() {
            "--model" => &mut model,
            "--class" => &mut class,
            "--version" => &mut version,
            "--type" => &mut fmu_type,
            "--output" => &mut output,
            _ => return Err(usage()),
        };
        if slot.replace(value.clone()).is_some() {
            return Err(BackendError::InvalidInput(format!(
                "duplicate FMI export option {key}"
            )));
        }
        index += 2;
    }
    let model = model.ok_or_else(usage)?;
    let class = class.ok_or_else(usage)?;
    let version = version.ok_or_else(usage)?;
    let fmu_type = fmu_type.ok_or_else(usage)?;
    let output = PathBuf::from(output.ok_or_else(usage)?);
    if output.extension().and_then(|extension| extension.to_str()) != Some("fmu") {
        return Err(BackendError::InvalidInput(
            "FMU output path must use the .fmu extension".into(),
        ));
    }
    let destination = std::path::absolute(&output)?;
    let metadata_path = output.with_extension("json");
    let metadata_destination = destination.with_extension("json");
    require_absent(&destination)?;
    require_absent(&metadata_destination)?;
    let parent = destination
        .parent()
        .ok_or_else(|| BackendError::InvalidInput("FMU output has no parent directory".into()))?;
    fs::create_dir_all(parent)?;
    // The backend must never write to final paths before we have verified
    // the archive and its requested identity. Stage on the destination
    // filesystem so complete files can be linked without replacing others.
    let stage = omola_core::TempDir::new_in(parent, "fmi-export")?;
    let staged_fmu = stage.path().join("artifact.fmu");
    let staged_metadata = stage.path().join("metadata.json");
    let source = PathBuf::from(model);
    let omc = Omc::discover()?;
    let result = omc.export_fmu(&source, &class, &version, &fmu_type, &staged_fmu)?;
    let report = validate_fmu(&staged_fmu)?;
    validate_export_identity(&report, &version, &fmu_type)?;
    let metadata = FmuMetadata {
        schema_version: 1,
        fmi_version: report.fmi_version.clone(),
        fmu_type: fmu_type.clone(),
        model: fs::canonicalize(&source)
            .unwrap_or(source)
            .display()
            .to_string(),
        class,
        omc_version: result.omc_version.clone(),
        platform: std::env::consts::ARCH.to_owned() + "-" + std::env::consts::OS,
        build_options: vec![format!("version={version}"), format!("fmuType={fmu_type}")],
        exported_at_unix_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    };
    let sidecar = serde_json::to_vec_pretty(&metadata)
        .map_err(|error| BackendError::InvalidInput(format!("invalid FMU metadata: {error}")))?;
    let mut file = File::create(&staged_metadata)?;
    file.write_all(&sidecar)?;
    file.write_all(b"\n")?;
    drop(file);
    publish_fmu_pair(
        &staged_fmu,
        &staged_metadata,
        &destination,
        &metadata_destination,
        |source, destination| fs::hard_link(source, destination),
    )?;
    Ok(format!(
        "Exported {} ({}) with {}\nValidated FMU: {}\nMetadata: {}\n",
        report.model_name,
        report.fmi_version,
        report.interfaces.join(", "),
        output.display(),
        metadata_path.display()
    ))
}

/// A dangling symlink or another filesystem entry is also occupied.
fn require_absent(path: &Path) -> Result<(), BackendError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(BackendError::InvalidInput(format!(
            "refusing to overwrite existing FMI output: {}",
            path.display()
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Publish completed files without replacement; the archive is the final
/// commit marker. There is no portable atomic two-path commit. If the second
/// link fails, do not delete either final pathname: concurrent replacement
/// cannot be excluded safely by comparing metadata and then unlinking.
fn publish_fmu_pair(
    staged_fmu: &Path,
    staged_metadata: &Path,
    destination: &Path,
    metadata_destination: &Path,
    mut link: impl FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<(), BackendError> {
    require_absent(destination)?;
    require_absent(metadata_destination)?;
    link(staged_metadata, metadata_destination).map_err(|error| {
        BackendError::InvalidInput(format!(
            "could not publish FMI metadata {} without overwriting: {error}; FMU was not published",
            metadata_destination.display()
        ))
    })?;
    link(staged_fmu, destination).map_err(|error| {
        BackendError::InvalidInput(format!(
            "could not publish FMU {} without overwriting: {error}; metadata {} was published but the FMU was not; inspect the output before retrying (no final files were removed)",
            destination.display(), metadata_destination.display()
        ))
    })?;
    Ok(())
}

fn validate_export_identity(
    report: &FmuReport,
    version: &str,
    fmu_type: &str,
) -> Result<(), BackendError> {
    let expected: &[&str] = match fmu_type {
        "me" => &["Model Exchange"],
        "cs" => &["Co-Simulation"],
        "me_cs" => &["Model Exchange", "Co-Simulation"],
        _ => {
            return Err(BackendError::InvalidInput(
                "unsupported FMI export interface".into(),
            ))
        }
    };
    if report.fmi_version != version
        || report.interfaces.len() != expected.len()
        || !expected
            .iter()
            .all(|value| report.interfaces.iter().any(|actual| actual == value))
    {
        return Err(BackendError::InvalidInput(format!(
            "FMU export identity mismatch: requested FMI {version} {fmu_type}, generated FMI {} with {}; no output published",
            report.fmi_version, report.interfaces.join(", ")
        )));
    }
    Ok(())
}

#[derive(Debug)]
struct FmuReport {
    fmi_version: String,
    model_name: String,
    interfaces: Vec<String>,
}

fn validate(path: &Path) -> Result<String, BackendError> {
    if !path.is_file() {
        return Err(BackendError::InvalidInput(format!(
            "FMU archive does not exist or is not a file: {}",
            path.display()
        )));
    }
    let report = validate_fmu(path)?;
    Ok(format!(
        "Valid FMU archive: {}\nFMI version: {}\nModel name: {}\nInterfaces: {}\n",
        path.display(),
        report.fmi_version,
        report.model_name,
        report.interfaces.join(", ")
    ))
}

fn validate_fmu(path: &Path) -> Result<FmuReport, BackendError> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file).map_err(|error| {
        BackendError::InvalidInput(format!("not a readable FMU ZIP archive: {error}"))
    })?;
    // zip 2.4 indexes entries by decoded filename, retaining the last of
    // duplicate central-directory records. The surviving central headers
    // must still cover the contiguous record sequence from its first offset.
    // Check fixed header lengths (also used by ZIP64) without interpreting
    // compressed data, filenames, or variable extra fields ourselves.
    let directory_start = archive.central_directory_start();
    let archive_offset = archive.offset();
    let comment_len = archive.comment().len() as u64;
    let mut entries = (0..archive.len())
        .map(|index| {
            archive.by_index_raw(index).map(|file| ZipEntrySpan {
                central: file.central_header_start(),
                local: file.header_start(),
                data: file.data_start(),
                compressed_size: file.compressed_size(),
                uncompressed_size: file.size(),
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| BackendError::InvalidInput(format!("invalid FMU ZIP entry: {error}")))?;
    entries.sort_unstable_by_key(|entry| entry.central);
    let has_binary = archive.file_names().any(|name| {
        name.strip_prefix("binaries/")
            .is_some_and(|relative| relative.contains('/') && !name.ends_with('/'))
    });
    let mut description = archive.by_name("modelDescription.xml").map_err(|error| {
        BackendError::InvalidInput(format!(
            "FMU archive is missing modelDescription.xml: {error}"
        ))
    })?;
    let mut xml = String::new();
    description.read_to_string(&mut xml).map_err(|error| {
        BackendError::InvalidInput(format!("cannot read modelDescription.xml: {error}"))
    })?;
    drop(description);
    if !has_binary {
        return Err(BackendError::InvalidInput(
            "FMU archive has no binaries/ entry; this validator requires a platform binary".into(),
        ));
    }
    verify_central_records(
        archive.into_inner(),
        archive_offset,
        directory_start,
        comment_len,
        &entries,
    )?;
    parse_model_description(&xml)
}

struct ZipEntrySpan {
    central: u64,
    local: u64,
    data: u64,
    compressed_size: u64,
    uncompressed_size: u64,
}

fn verify_central_records(
    mut file: File,
    archive_offset: u64,
    directory_start: u64,
    comment_len: u64,
    entries: &[ZipEntrySpan],
) -> Result<(), BackendError> {
    let invalid = || {
        BackendError::InvalidInput(
            "ambiguous or noncontiguous FMU ZIP central-directory records".into(),
        )
    };
    let file_len = file.metadata()?.len();
    let mut expected = directory_start;
    let mut local_ranges = Vec::with_capacity(entries.len());
    let mut local_starts = entries.iter().map(|entry| entry.local).collect::<Vec<_>>();
    local_starts.sort_unstable();
    if local_starts.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(invalid());
    }
    for entry in entries {
        let offset = entry.central;
        if offset != expected || offset.checked_add(46).is_none_or(|end| end > file_len) {
            return Err(invalid());
        }
        file.seek(SeekFrom::Start(offset))?;
        let mut header = [0u8; 46];
        file.read_exact(&mut header)?;
        if header[..4] != [0x50, 0x4b, 0x01, 0x02] {
            return Err(invalid());
        }
        // A nonzero per-entry disk field (including ZIP64 disk sentinel)
        // contradicts this single-volume validation profile. zip 2.4 does
        // not interpret the entry disk number when locating local data.
        if zip_u16(&header, 34) != 0 {
            return Err(BackendError::InvalidInput(
                "FMU ZIP entry disk must be zero in a single-volume archive".into(),
            ));
        }
        let variable_len = [28, 30, 32]
            .into_iter()
            .map(|i| u64::from(u16::from_le_bytes([header[i], header[i + 1]])))
            .sum::<u64>();
        expected = offset
            .checked_add(46 + variable_len)
            .filter(|end| *end <= file_len)
            .ok_or_else(invalid)?;
        // Other ZIP readers may use local headers, so require the same
        // raw filename, compression/flags, and non-overlapping compressed
        // spans. The zip library has already resolved offsets and ZIP64
        // sizes. This does not decompress or verify executable payloads.
        let local = read_zip_record::<30>(&mut file, entry.local, file_len)?;
        if local[..4] != [0x50, 0x4b, 0x03, 0x04]
            || entry.local < archive_offset
            || zip_u16(&local, 6) != zip_u16(&header, 8)
            || zip_u16(&local, 8) != zip_u16(&header, 10)
            || zip_u16(&local, 26) != zip_u16(&header, 28)
        {
            return Err(invalid());
        }
        let name_len = u64::from(zip_u16(&header, 28));
        let local_extra_len = u64::from(zip_u16(&local, 28));
        let local_name_start = entry.local.checked_add(30).ok_or_else(invalid)?;
        let local_extra_start = local_name_start.checked_add(name_len).ok_or_else(invalid)?;
        if local_extra_start.checked_add(local_extra_len) != Some(entry.data) {
            return Err(invalid());
        }
        let mut end = entry
            .data
            .checked_add(entry.compressed_size)
            .filter(|end| *end <= directory_start)
            .ok_or_else(invalid)?;
        let mut central_name = vec![0u8; name_len as usize];
        let mut local_name = vec![0u8; name_len as usize];
        file.seek(SeekFrom::Start(offset + 46))?;
        file.read_exact(&mut central_name)?;
        file.seek(SeekFrom::Start(local_name_start))?;
        file.read_exact(&mut local_name)?;
        if central_name != local_name {
            return Err(invalid());
        }
        // With a data descriptor, local CRC/sizes need not be final. For
        // ordinary non-descriptor entries, compare values; ZIP64 local
        // placeholders must have an actual size field in the local extra
        // data matching the corresponding parsed central size.
        if zip_u16(&header, 8) & 8 == 0 {
            if zip_u32(&local, 14) != zip_u32(&header, 16) {
                return Err(invalid());
            }
            let local_uncompressed = zip_u32(&local, 22);
            let local_compressed = zip_u32(&local, 18);
            if (local_uncompressed != u32::MAX
                && u64::from(local_uncompressed) != entry.uncompressed_size)
                || (local_compressed != u32::MAX
                    && u64::from(local_compressed) != entry.compressed_size)
            {
                return Err(invalid());
            }
            if local_uncompressed == u32::MAX || local_compressed == u32::MAX {
                let mut extra = vec![0u8; local_extra_len as usize];
                file.seek(SeekFrom::Start(local_extra_start))?;
                file.read_exact(&mut extra)?;
                let mut remaining = extra.as_slice();
                let mut zip64 = None;
                while !remaining.is_empty() {
                    if remaining.len() < 4 {
                        return Err(invalid());
                    }
                    let length = usize::from(zip_u16(remaining, 2));
                    if remaining.len() < 4 + length {
                        return Err(invalid());
                    }
                    if zip_u16(remaining, 0) == 1
                        && zip64.replace(&remaining[4..4 + length]).is_some()
                    {
                        return Err(invalid());
                    }
                    remaining = &remaining[4 + length..];
                }
                let mut sizes = zip64.ok_or_else(invalid)?;
                for (value, actual) in [
                    (local_uncompressed, entry.uncompressed_size),
                    (local_compressed, entry.compressed_size),
                ] {
                    if value == u32::MAX {
                        if sizes.len() < 8 || zip_u64(sizes, 0) != actual {
                            return Err(invalid());
                        }
                        sizes = &sizes[8..];
                    }
                }
            }
        } else {
            let local_crc = zip_u32(&local, 14);
            let local_compressed = zip_u32(&local, 18);
            let local_uncompressed = zip_u32(&local, 22);
            if (local_crc != 0 && local_crc != zip_u32(&header, 16))
                || (local_compressed != 0
                    && local_compressed != u32::MAX
                    && u64::from(local_compressed) != entry.compressed_size)
                || (local_uncompressed != 0
                    && local_uncompressed != u32::MAX
                    && u64::from(local_uncompressed) != entry.uncompressed_size)
            {
                return Err(invalid());
            }
            let wide = local_compressed == u32::MAX
                || local_uncompressed == u32::MAX
                || zip_u32(&header, 20) == u32::MAX
                || zip_u32(&header, 24) == u32::MAX
                || entry.compressed_size > u64::from(u32::MAX)
                || entry.uncompressed_size > u64::from(u32::MAX);
            let index = local_starts
                .binary_search(&entry.local)
                .map_err(|_| invalid())?;
            let boundary = local_starts
                .get(index + 1)
                .copied()
                .unwrap_or(directory_start);
            end = verify_data_descriptor(
                &mut file,
                end,
                boundary,
                zip_u32(&header, 16),
                entry.compressed_size,
                entry.uncompressed_size,
                wide,
            )?;
        }
        local_ranges.push((entry.local, end));
    }
    local_ranges.sort_unstable();
    if local_ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err(invalid());
    }
    // ZipArchive trusts the footer's claimed record count. Ensure its
    // surviving entry sequence reaches the actual directory terminator,
    // and independently cross-check fixed footer fields. A smaller forged
    // count must not hide a trailing conflicting central record. Only the
    // ordinary single-volume footer and ZIP64 footer/locator are supported;
    // other interposed records or arbitrary trailing data fail closed.
    let eocd_position = file_len.checked_sub(22 + comment_len).ok_or_else(invalid)?;
    let eocd = read_zip_record::<22>(&mut file, eocd_position, file_len)?;
    if eocd[..4] != [0x50, 0x4b, 0x05, 0x06]
        || zip_u16(&eocd, 4) != 0
        || zip_u16(&eocd, 6) != 0
        || u64::from(zip_u16(&eocd, 20)) != comment_len
    {
        return Err(invalid());
    }
    let count = entries.len() as u64;
    let directory_size = expected.checked_sub(directory_start).ok_or_else(invalid)?;
    let relative_start = directory_start
        .checked_sub(archive_offset)
        .ok_or_else(invalid)?;
    if expected == eocd_position {
        if u64::from(zip_u16(&eocd, 8)) != count
            || u64::from(zip_u16(&eocd, 10)) != count
            || u64::from(zip_u32(&eocd, 12)) != directory_size
            || u64::from(zip_u32(&eocd, 16)) != relative_start
        {
            return Err(invalid());
        }
    } else {
        // ZIP64 record has a 12-byte prefix plus a payload of at least 44
        // bytes, followed immediately by the fixed 20-byte ZIP64 locator.
        // All extents are checked without allocating based on archive data.
        let footer = read_zip_record::<56>(&mut file, expected, file_len)?;
        let locator_position = eocd_position.checked_sub(20).ok_or_else(invalid)?;
        let locator = read_zip_record::<20>(&mut file, locator_position, file_len)?;
        let payload_size = zip_u64(&footer, 4);
        if footer[..4] != [0x50, 0x4b, 0x06, 0x06]
            || payload_size < 44
            || expected
                .checked_add(12)
                .and_then(|n| n.checked_add(payload_size))
                != Some(locator_position)
            || locator[..4] != [0x50, 0x4b, 0x06, 0x07]
            || zip_u32(&locator, 4) != 0
            || zip_u32(&locator, 16) != 1
            || archive_offset.checked_add(zip_u64(&locator, 8)) != Some(expected)
            || zip_u32(&footer, 16) != 0
            || zip_u32(&footer, 20) != 0
            || zip_u64(&footer, 24) != count
            || zip_u64(&footer, 32) != count
            || zip_u64(&footer, 40) != directory_size
            || zip_u64(&footer, 48) != relative_start
        {
            return Err(invalid());
        }
        // The legacy fields may be saturated placeholders, or may repeat
        // the ZIP64 values. Neither contradictory count nor size is valid.
        for (legacy, sentinel, actual) in [
            (u64::from(zip_u16(&eocd, 8)), u64::from(u16::MAX), count),
            (u64::from(zip_u16(&eocd, 10)), u64::from(u16::MAX), count),
            (
                u64::from(zip_u32(&eocd, 12)),
                u64::from(u32::MAX),
                directory_size,
            ),
            (
                u64::from(zip_u32(&eocd, 16)),
                u64::from(u32::MAX),
                relative_start,
            ),
        ] {
            if legacy != sentinel && legacy != actual {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

/// Bit 3 requires a descriptor immediately after compressed data. Its
/// optional four-byte signature can also be a legitimate CRC, so test both
/// interpretations against the central record and reject ambiguity. The
/// per-entry ZIP64 size indicators determine the size field width; an
/// archive-wide ZIP64 footer alone does not make every entry a ZIP64 entry.
fn verify_data_descriptor(
    file: &mut File,
    start: u64,
    boundary: u64,
    crc: u32,
    compressed: u64,
    uncompressed: u64,
    wide: bool,
) -> Result<u64, BackendError> {
    let invalid = || {
        BackendError::InvalidInput("missing, invalid or ambiguous FMU ZIP data descriptor".into())
    };
    let available = boundary.checked_sub(start).ok_or_else(invalid)?;
    let length = available.min(24) as usize;
    let mut bytes = [0u8; 24];
    file.seek(SeekFrom::Start(start))?;
    file.read_exact(&mut bytes[..length])?;
    let payload = if wide { 20 } else { 12 };
    let mut matching_end = None;
    for prefix in [0usize, 4] {
        if length < prefix + payload || (prefix != 0 && zip_u32(&bytes, 0) != 0x08074b50) {
            continue;
        }
        let fields = &bytes[prefix..prefix + payload];
        if zip_u32(fields, 0) != crc {
            continue;
        }
        let (c, u) = if wide {
            (zip_u64(fields, 4), zip_u64(fields, 12))
        } else {
            (u64::from(zip_u32(fields, 4)), u64::from(zip_u32(fields, 8)))
        };
        if (c, u) == (compressed, uncompressed) {
            let end = start
                .checked_add((prefix + payload) as u64)
                .filter(|end| *end <= boundary)
                .ok_or_else(invalid)?;
            if matching_end.replace(end).is_some() {
                return Err(invalid());
            }
        }
    }
    matching_end.ok_or_else(invalid)
}

fn read_zip_record<const N: usize>(
    file: &mut File,
    offset: u64,
    file_len: u64,
) -> Result<[u8; N], BackendError> {
    if offset
        .checked_add(N as u64)
        .is_none_or(|end| end > file_len)
    {
        return Err(BackendError::InvalidInput(
            "invalid FMU ZIP footer bounds".into(),
        ));
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut record = [0u8; N];
    file.read_exact(&mut record)?;
    Ok(record)
}

// Called with fixed offsets into checked fixed-size ZIP record arrays.
fn zip_u16(record: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(
        record[offset..offset + 2]
            .try_into()
            .expect("fixed record field"),
    )
}
fn zip_u32(record: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        record[offset..offset + 4]
            .try_into()
            .expect("fixed record field"),
    )
}
fn zip_u64(record: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(
        record[offset..offset + 8]
            .try_into()
            .expect("fixed record field"),
    )
}

fn parse_model_description(xml: &str) -> Result<FmuReport, BackendError> {
    // Strict XML parsing (DTD disabled by default) rejects malformed or
    // ambiguous names, attributes, references, and multiple roots even in
    // content we do not otherwise interpret. This is not full FMI XSD validation.
    let invalid = |reason: &str| {
        BackendError::InvalidInput(format!("invalid modelDescription.xml: {reason}"))
    };
    let document = roxmltree::Document::parse(xml).map_err(|error| invalid(&error.to_string()))?;
    let root = document.root_element();
    if root.tag_name().namespace().is_some() || root.tag_name().name() != "fmiModelDescription" {
        return Err(invalid(
            "expected a single unqualified fmiModelDescription root element",
        ));
    }
    let fmi_version = root
        .attribute("fmiVersion")
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid("has no fmiVersion"))?
        .to_owned();
    let model_name = root
        .attribute("modelName")
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid("has no modelName"))?
        .to_owned();
    if fmi_version == "1.0" {
        // FMI 1.0 Model Exchange identifies the exported implementation
        // with root modelIdentifier, not FMI 2.0 interface elements. FMI
        // 1.0 Co-Simulation extends this schema with Implementation.
        // References: FMI for ME 1.0 §3.1 and FMI for CS 1.0 §3.1.
        for child in root.children().filter(roxmltree::Node::is_element) {
            match child.tag_name().name() {
                "Implementation" => return Err(invalid(
                    "FMI 1.0 Co-Simulation Implementation is unsupported; only Model Exchange is supported",
                )),
                "ModelExchange" | "CoSimulation" | "ScheduledExecution" => return Err(invalid(
                    "FMI 1.0 may not declare later-version interface elements",
                )),
                _ => {}
            }
        }
        let identifier = root
            .attribute("modelIdentifier")
            .ok_or_else(|| invalid("FMI 1.0 Model Exchange requires root modelIdentifier"))?;
        let mut bytes = identifier.bytes();
        if !bytes
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == b'_')
            || !bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Err(invalid(
                "FMI 1.0 root modelIdentifier must be a nonempty C identifier",
            ));
        }
        return Ok(FmuReport {
            fmi_version,
            model_name,
            interfaces: vec!["Model Exchange".into()],
        });
    }
    let mut interfaces = Vec::new();
    for child in root.children().filter(roxmltree::Node::is_element) {
        let tag = child.tag_name();
        let interface = match tag.name() {
            "ModelExchange" => "Model Exchange",
            "CoSimulation" => "Co-Simulation",
            _ => continue,
        };
        if tag.namespace().is_some() {
            return Err(invalid("FMI interface declaration must be unqualified"));
        }
        if interfaces.iter().any(|existing| existing == interface) {
            return Err(invalid("duplicate FMI interface"));
        }
        interfaces.push(interface.to_owned());
    }
    if interfaces.is_empty() {
        return Err(BackendError::InvalidInput(
            "modelDescription.xml declares no FMI interface".into(),
        ));
    }
    Ok(FmuReport {
        fmi_version,
        model_name,
        interfaces,
    })
}

fn usage() -> BackendError {
    BackendError::InvalidInput(
        "usage: fmi capabilities | fmi export --model FILE.mo --class Model.Name --version 2.0 --type me|cs|me_cs --output FILE.fmu | fmi validate FILE.fmu | fmi import --file FILE.fmu --output-dir NEW_DIRECTORY".into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_description_requires_valid_fmi_metadata_and_interface() {
        let xml = r#"<fmiModelDescription fmiVersion="2.0" modelName="Example"><CoSimulation/></fmiModelDescription>"#;
        let result = parse_model_description(xml).unwrap();
        assert_eq!(result.fmi_version, "2.0");
        assert_eq!(result.model_name, "Example");
        assert_eq!(result.interfaces, ["Co-Simulation"]);
        assert!(parse_model_description("<fmiModelDescription/>").is_err());
        assert!(parse_model_description("<wrapper><fmiModelDescription fmiVersion=\"2.0\" modelName=\"Example\"><CoSimulation/></fmiModelDescription></wrapper>").is_err());
    }

    #[test]
    fn unsupported_interface_is_not_accepted() {
        let xml = r#"<fmiModelDescription fmiVersion="2.0" modelName="Example"/>"#;
        assert!(parse_model_description(xml)
            .unwrap_err()
            .to_string()
            .contains("no FMI interface"));
    }

    #[test]
    fn descriptor_signature_equal_to_crc_is_not_a_format_discriminator() {
        // The signature bit pattern is itself a possible CRC. Exercise
        // ambiguity without allocating the compressed size represented by
        // those words (the real archive path independently bounds spans).
        let dir =
            omola_core::TempDir::new_in(&std::env::temp_dir(), "fmi-descriptor-signature").unwrap();
        let path = dir.path().join("descriptor.bin");
        let signature = 0x08074b50u32;
        for (words, expected_end) in [
            (vec![signature, 7, 9], 12),
            (vec![signature, signature, 7, 9], 16),
        ] {
            let bytes = words
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>();
            fs::write(&path, &bytes).unwrap();
            assert_eq!(
                verify_data_descriptor(
                    &mut File::open(&path).unwrap(),
                    0,
                    bytes.len() as u64,
                    signature,
                    7,
                    9,
                    false
                )
                .unwrap(),
                expected_end
            );
        }
        let bytes = [signature; 4]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        fs::write(&path, &bytes).unwrap();
        assert!(verify_data_descriptor(
            &mut File::open(&path).unwrap(),
            0,
            16,
            signature,
            u64::from(signature),
            u64::from(signature),
            false
        )
        .is_err());
    }

    #[test]
    fn pair_race_does_not_remove_any_final_path() {
        let dir = omola_core::TempDir::new_in(&std::env::temp_dir(), "fmi-pair-race").unwrap();
        let staged_fmu = dir.path().join("staged.fmu");
        let staged_metadata = dir.path().join("staged.json");
        let fmu = dir.path().join("final.fmu");
        let metadata = dir.path().join("final.json");
        fs::write(&staged_fmu, b"validated archive").unwrap();
        fs::write(&staged_metadata, b"new metadata").unwrap();
        let err = publish_fmu_pair(
            &staged_fmu,
            &staged_metadata,
            &fmu,
            &metadata,
            |src, dst| {
                if dst == metadata {
                    fs::write(&metadata, b"other metadata")?;
                }
                fs::hard_link(src, dst)
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("FMU was not published"));
        assert_eq!(fs::read(&metadata).unwrap(), b"other metadata");
        assert!(!fmu.exists());

        // New independent destination. The archive appears only after our
        // metadata was linked; preserve both paths and report the orphan.
        let fmu = dir.path().join("race.fmu");
        let metadata = dir.path().join("race.json");
        let err = publish_fmu_pair(
            &staged_fmu,
            &staged_metadata,
            &fmu,
            &metadata,
            |src, dst| {
                if dst == fmu {
                    fs::write(&fmu, b"other archive")?;
                }
                fs::hard_link(src, dst)
            },
        )
        .unwrap_err();
        assert!(err
            .to_string()
            .contains("was published but the FMU was not"));
        assert_eq!(fs::read(&metadata).unwrap(), b"new metadata");
        assert_eq!(fs::read(&fmu).unwrap(), b"other archive");
    }

    #[test]
    fn export_options_reject_unknown_and_duplicate_arguments_without_omc() {
        let unknown = run(&["export".into(), "--unsupported".into(), "x".into()]);
        assert!(unknown.unwrap_err().to_string().contains("usage: fmi"));
        let duplicate = run(&[
            "export".into(),
            "--model".into(),
            "a.mo".into(),
            "--model".into(),
            "b.mo".into(),
        ]);
        assert!(duplicate
            .unwrap_err()
            .to_string()
            .contains("duplicate FMI export option"));
    }

    #[test]
    fn capability_profile_is_explicit_for_unprobed_versions() {
        assert!(capability_profile("OpenModelica 1.27.1").contains("matches"));
        assert!(
            capability_profile("OpenModelica 1.28.0").contains("live FMI probing is unavailable")
        );
    }

    #[test]
    fn missing_omc_reports_a_capability_probe_setup_diagnostic() {
        let old = std::env::var_os("OMOLA_OMC");
        std::env::set_var("OMOLA_OMC", "target/omc-that-does-not-exist");
        let error = capabilities().unwrap_err().to_string();
        if let Some(old) = old {
            std::env::set_var("OMOLA_OMC", old);
        } else {
            std::env::remove_var("OMOLA_OMC");
        }
        assert!(error.contains("OMOLA_OMC points to a missing or non-file path"));
    }

    #[test]
    fn import_arguments_are_validated_before_omc_is_required() {
        let error = run(&["import".into(), "--file".into()]).unwrap_err();
        assert!(error.to_string().contains("usage: fmi"));
    }
}
