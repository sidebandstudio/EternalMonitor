use std::time::{Duration, Instant};

use tracing::{info, warn};
use windows_future::{AsyncOperationProgressHandler, AsyncStatus};
use windows_latest::core::{Interface, GUID, HRESULT, HSTRING};
use windows_latest::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED,
};

use super::super::way::NotInstalled;
use super::super::{Install, Progress};
use super::winget::*;
use super::Term;
use crate::transport::apple_usb::apple_devices_installed;

/// Apple Devices in the Microsoft Store.
const APPLE_DEVICES: &str = "9NP83LWLPZ9K";
const PACKAGE_MANAGER: GUID = GUID::from_u128(0xC53A4F16_787E_42A4_B304_29EFFB4BF597);
const FIND_OPTIONS: GUID = GUID::from_u128(0x572DED96_9C60_4526_8F92_EE7D91D38C1A);
const MATCH_FILTER: GUID = GUID::from_u128(0xD02C9DAF_99DC_429C_B503_4E504E4AB000);
const INSTALL_OPTIONS: GUID = GUID::from_u128(0x1095F097_EB96_453B_B4E6_1613637F3B14);
const COMPOSITE_OPTIONS: GUID = GUID::from_u128(0x526534B8_7E46_47C8_8416_B1685C327D37);
/// Windows has the app ready a moment after winget says so.
const APPEARS: Duration = Duration::from_secs(20);

/// Installs it on a thread of its own, and says through `install` how it
/// goes.
pub fn start(install: Install) {
    std::thread::spawn(move || {
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(Failed::from)
            .and_then(|()| {
                let result = run(&install);
                unsafe { CoUninitialize() };
                result
            });
        install.done(result.map_err(|failed| {
            warn!(step = failed.step, code = %format!("{:#010x}", failed.code), "Can't install Apple Devices");
            failed.why.unwrap_or_else(|| super::why(failed.code))
        }));
    });
}

struct Failed {
    step: &'static str,
    code: u32,
    /// When winget has a word for it.
    why: Option<NotInstalled>,
}

impl From<windows_latest::core::Error> for Failed {
    fn from(error: windows_latest::core::Error) -> Self {
        Self::at("winget", error.code(), None)
    }
}

impl Failed {
    fn at(step: &'static str, code: HRESULT, why: Option<NotInstalled>) -> Self {
        Self {
            step,
            code: code.0 as u32,
            why,
        }
    }
}

/// winget runs these in a process of its own.
fn create<T: Interface>(class: &GUID) -> windows_latest::core::Result<T> {
    let made: windows_latest::core::IUnknown =
        unsafe { CoCreateInstance(class, None, CLSCTX_LOCAL_SERVER)? };
    made.cast()
}

/// The user has agreed to the terms our window shows. To others they have to
/// say yes in the Store.
fn agree(terms: impl Iterator<Item = windows_latest::core::Result<Term>>) -> Result<(), Failed> {
    let terms: Vec<Term> = terms.collect::<Result<_, _>>()?;
    if super::agreed(&terms) {
        return Ok(());
    }
    Err(Failed::at("terms", HRESULT(0), Some(NotInstalled::Terms)))
}

/// Apple Devices in the Store, with nothing left to agree to.
fn find() -> Result<(PackageManager, CatalogPackage), Failed> {
    let manager: PackageManager = create(&PACKAGE_MANAGER)?;
    let store = manager.GetPredefinedPackageCatalog(PredefinedPackageCatalog::MicrosoftStore)?;
    let terms = store.SourceAgreements()?;
    let terms = (0..terms.Size()?).map(|at| {
        let term = terms.GetAt(at)?;
        Ok(Term {
            label: term.Label()?.to_string(),
            text: term.Text()?.to_string(),
            url: term.Url()?.to_string(),
        })
    });
    agree(terms)?;
    store.SetAcceptSourceAgreements(true)?;
    let options: CreateCompositePackageCatalogOptions = create(&COMPOSITE_OPTIONS)?;
    options.Catalogs()?.Append(&store)?;
    options
        .SetCompositeSearchBehavior(CompositeSearchBehavior::RemotePackagesFromRemoteCatalogs)?;
    let connected = manager.CreateCompositePackageCatalog(&options)?.Connect()?;
    if connected.Status()? != ConnectResultStatus::Ok {
        // The Store's catalog is on the internet.
        let code = connected.ExtendedErrorCode().unwrap_or_default();
        let why = Some(super::why(code.0 as u32)).filter(|why| *why != NotInstalled::Other);
        let why = why.or(Some(NotInstalled::Offline));
        return Err(Failed::at("connect", code, why));
    }

    let filter: PackageMatchFilter = create(&MATCH_FILTER)?;
    filter.SetField(PackageMatchField::Id)?;
    filter.SetOption(PackageFieldMatchOption::EqualsCaseInsensitive)?;
    filter.SetValue(&HSTRING::from(APPLE_DEVICES))?;
    let find: FindPackagesOptions = create(&FIND_OPTIONS)?;
    find.Filters()?.Append(&filter)?;
    let found = connected.PackageCatalog()?.FindPackages(&find)?.Matches()?;
    if found.Size()? == 0 {
        // The Store doesn't offer it to this Windows, or in this country.
        return Err(Failed::at("find", HRESULT(0), Some(NotInstalled::Other)));
    }
    // By number: a list from another process can't be walked through.
    let package = found.GetAt(0)?.CatalogPackage()?;

    let version = package.DefaultInstallVersion()?;
    let terms = version.GetCatalogPackageMetadata()?.Agreements()?;
    let terms = (0..terms.Size()?).map(|at| {
        let term = terms.GetAt(at)?;
        Ok(Term {
            label: term.Label()?.to_string(),
            text: term.Text()?.to_string(),
            url: term.Url()?.to_string(),
        })
    });
    agree(terms)?;
    Ok((manager, package))
}

fn run(install: &Install) -> Result<(), Failed> {
    let (manager, package) = find()?;
    let options: InstallOptions = create(&INSTALL_OPTIONS)?;
    options.SetAcceptPackageAgreements(true)?;
    options.SetPackageInstallMode(PackageInstallMode::Silent)?;
    options.SetPackageInstallScope(PackageInstallScope::Any)?;
    let running = manager.InstallPackageAsync(&package, &options)?;
    let progress = install.clone();
    running.SetProgress(&AsyncOperationProgressHandler::new(move |_, now| {
        let now: &InstallProgress = &now;
        progress.progress(match now.State {
            PackageInstallProgressState::Queued => Progress::Starting,
            PackageInstallProgressState::Downloading => {
                Progress::Getting(now.DownloadProgress.clamp(0.0, 1.0) as f32)
            }
            _ => Progress::Installing,
        });
        Ok(())
    }))?;
    while running.Status()? == AsyncStatus::Started {
        if install.stopped() {
            info!("Stopped installing Apple Devices");
            let _ = running.Cancel();
            return Err(Failed::at("stopped", HRESULT(0), Some(NotInstalled::Other)));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let result = running.GetResults()?;
    let status = result.Status()?;
    if status != InstallResultStatus::Ok {
        let code = result.ExtendedErrorCode().unwrap_or_default();
        let why = match status {
            InstallResultStatus::BlockedByPolicy => Some(NotInstalled::Blocked),
            InstallResultStatus::NoApplicableInstallers => Some(NotInstalled::OldWindows),
            _ => None,
        };
        return Err(Failed::at("install", code, why));
    }
    let until = Instant::now() + APPEARS;
    while !apple_devices_installed() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asks the real Store, and installs nothing.
    #[test]
    #[ignore = "needs winget and the internet"]
    fn the_store_has_apple_devices_and_we_agree_to_its_terms() {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.unwrap();
        let found = find().map_err(|failed| (failed.step, failed.code));
        let name = found.map(|(_, package)| package.Id().unwrap().to_string());
        assert_eq!(name, Ok(APPLE_DEVICES.to_string()));
    }
}
