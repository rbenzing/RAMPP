//! Detects a missing or outdated Visual C++ runtime.
//!
//! Apache, MySQL and PHP all load `vcruntime140.dll`, and Microsoft requires the
//! installed runtime to be at least as new as the build tools that produced the
//! program. `rampp.exe` links the runtime statically (`.cargo/config.toml`), so it
//! can still start and report the problem.

use crate::state::{RampConfig, Service};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use windows::core::{w, HSTRING};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
};

pub const DOWNLOAD_URL: &str = "https://aka.ms/vc14/vc_redist.x64.exe";

const RUNTIME_DLL: &str = "vcruntime140.dll";

type Version = (u16, u16);

/// What one installed service needs, and what Windows would load for it.
struct Finding {
    service: Service,
    needs: Version,
    /// None when no runtime DLL exists at all.
    has: Option<Version>,
}

/// A user-facing description of the problem, or None when the runtime is fine.
pub fn check(cfg: &RampConfig) -> Option<String> {
    let system_dir = Path::new(&crate::paths::system_root()).join("System32");
    check_in(
        &system_dir,
        &[
            (Service::Apache, &cfg.apache.bin),
            (Service::Mysql, &cfg.mysql.bin),
            (Service::Php, &cfg.php.bin),
        ],
    )
}

fn check_in(system_dir: &Path, bins: &[(Service, &Path)]) -> Option<String> {
    let findings: Vec<Finding> = bins
        .iter()
        .filter_map(|&(service, bin)| inspect(service, bin, system_dir))
        .collect();
    describe(&findings)
}

/// None when the binary is not installed, or a version cannot be read: an
/// unreadable version is not evidence of a problem worth warning about.
fn inspect(service: Service, bin: &Path, system_dir: &Path) -> Option<Finding> {
    let needs = toolset_version(bin)?;
    // Same order as the Windows loader: beside the program, then System32.
    let dll = [bin.parent()?, system_dir]
        .into_iter()
        .map(|dir| dir.join(RUNTIME_DLL))
        .find(|dll| dll.is_file());
    let has = match dll {
        Some(dll) => Some(file_version(&dll)?),
        None => None,
    };
    Some(Finding {
        service,
        needs,
        has,
    })
}

fn describe(findings: &[Finding]) -> Option<String> {
    let affected: Vec<&Finding> = findings.iter().filter(|f| f.has < Some(f.needs)).collect();
    let names = affected
        .iter()
        .map(|f| f.service.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let (major, minor) = affected.iter().map(|f| f.needs).max()?;

    // None sorts first, so a missing runtime wins over an outdated one.
    Some(match affected.iter().map(|f| f.has).min()? {
        None => format!(
            "Visual C++ runtime is not installed. {names} cannot start without it. \
             Install version {major}.{minor} or later, then restart RAMPP."
        ),
        Some((has_major, has_minor)) => format!(
            "Visual C++ runtime {has_major}.{has_minor} is older than {names} needs. \
             Install version {major}.{minor} or later, then restart RAMPP."
        ),
    })
}

/// The MSVC toolset version the linker stamped into a PE file's optional header.
fn toolset_version(exe: &Path) -> Option<Version> {
    const PE_OFFSET_FIELD: u64 = 0x3c;
    /// "PE\0\0" (4) + COFF header (20) + optional header magic (2).
    const LINKER_VERSION: usize = 26;

    let mut file = std::fs::File::open(exe).ok()?;
    let mut offset = [0u8; 4];
    file.seek(SeekFrom::Start(PE_OFFSET_FIELD)).ok()?;
    file.read_exact(&mut offset).ok()?;

    let mut header = [0u8; LINKER_VERSION + 2];
    file.seek(SeekFrom::Start(u32::from_le_bytes(offset).into()))
        .ok()?;
    file.read_exact(&mut header).ok()?;
    header.starts_with(b"PE\0\0").then(|| {
        (
            header[LINKER_VERSION].into(),
            header[LINKER_VERSION + 1].into(),
        )
    })
}

fn file_version(path: &Path) -> Option<Version> {
    let name = HSTRING::from(path.as_os_str());
    // SAFETY: `data` is exactly the size Windows asked for, and `info` points into
    // it, so it is read before `data` is dropped.
    unsafe {
        let size = GetFileVersionInfoSizeW(&name, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&name, 0, size, data.as_mut_ptr().cast()).ok()?;

        let mut info = std::ptr::null_mut();
        let mut len = 0u32;
        let found = VerQueryValueW(data.as_ptr().cast(), w!("\\"), &mut info, &mut len);
        if !found.as_bool() || (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>() {
            return None;
        }
        let version = info
            .cast::<VS_FIXEDFILEINFO>()
            .read_unaligned()
            .dwFileVersionMS;
        Some(((version >> 16) as u16, (version & 0xffff) as u16))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn finding(service: Service, needs: Version, has: Option<Version>) -> Finding {
        Finding {
            service,
            needs,
            has,
        }
    }

    /// The smallest file `toolset_version` accepts, stamped with a linker version.
    fn fake_exe(dir: &Path, (major, minor): (u8, u8)) -> PathBuf {
        let mut pe = vec![0u8; 0x40];
        pe[0x3c] = 0x40;
        pe.extend(b"PE\0\0");
        pe.extend([0u8; 22]);
        pe.extend([major, minor]);
        let path = dir.join("service.exe");
        std::fs::write(&path, pe).unwrap();
        path
    }

    #[test]
    fn missing_runtime_is_reported_with_the_version_to_install() {
        let bin_dir = TempDir::new().unwrap();
        let empty_system_dir = TempDir::new().unwrap();
        let exe = fake_exe(bin_dir.path(), (14, 52));

        let msg = check_in(empty_system_dir.path(), &[(Service::Apache, &exe)]).unwrap();

        assert!(msg.contains("not installed"), "got: {msg}");
        assert!(msg.contains("Apache"), "got: {msg}");
        assert!(msg.contains("14.52"), "got: {msg}");
    }

    #[test]
    fn older_runtime_names_only_the_services_that_need_a_newer_one() {
        let msg = describe(&[
            finding(Service::Apache, (14, 52), Some((14, 50))),
            finding(Service::Mysql, (14, 44), Some((14, 50))),
        ])
        .unwrap();

        assert!(
            msg.contains("14.50 is older than Apache needs"),
            "got: {msg}"
        );
        assert!(msg.contains("14.52"), "got: {msg}");
        assert!(!msg.contains("MySQL"), "got: {msg}");
    }

    #[test]
    fn same_or_newer_runtime_is_not_reported() {
        assert!(describe(&[
            finding(Service::Apache, (14, 52), Some((14, 52))),
            finding(Service::Php, (14, 44), Some((14, 52))),
        ])
        .is_none());
    }

    #[test]
    fn services_that_are_not_installed_are_not_reported() {
        let dir = TempDir::new().unwrap();
        let absent = dir.path().join("httpd.exe");
        assert!(check_in(dir.path(), &[(Service::Apache, &absent)]).is_none());
    }

    #[test]
    fn files_that_are_not_programs_are_not_reported() {
        let dir = TempDir::new().unwrap();
        let text = dir.path().join("httpd.exe");
        std::fs::write(&text, "not a program ".repeat(20)).unwrap();
        assert!(check_in(dir.path(), &[(Service::Apache, &text)]).is_none());
    }

    #[test]
    fn a_runtime_beside_the_program_is_found_before_the_system_one() {
        let bin_dir = TempDir::new().unwrap();
        let empty_system_dir = TempDir::new().unwrap();
        let exe = fake_exe(bin_dir.path(), (14, 52));
        // Any versioned system DLL will do as a stand-in; Windows' own are 10.0.
        let kernel32 = Path::new(&crate::paths::system_root()).join("System32/kernel32.dll");
        std::fs::copy(kernel32, bin_dir.path().join(RUNTIME_DLL)).unwrap();

        let msg = check_in(empty_system_dir.path(), &[(Service::Apache, &exe)]).unwrap();

        assert!(msg.contains("10.0 is older"), "got: {msg}");
    }

    #[test]
    fn reads_the_toolset_version_of_a_real_program() {
        let (major, _) = toolset_version(&std::env::current_exe().unwrap()).unwrap();
        assert_eq!(major, 14);
    }
}
