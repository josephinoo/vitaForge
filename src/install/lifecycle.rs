use anyhow::Result;

fn clean_title(titleid: &str) -> Result<String> {
    let id = titleid.trim().to_uppercase();
    if id.len() != 9 || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        anyhow::bail!("'{titleid}' is not a valid title id");
    }
    Ok(id)
}

/// Hands the screen over to another app, the way an app updater does.
/// The caller exits afterwards so the Vita switches cleanly.
#[cfg(target_os = "vita")]
pub fn launch(titleid: &str) -> Result<()> {
    let id = clean_title(titleid)?;
    let uri = std::ffi::CString::new(format!("psgm:play?titleid={id}"))?;
    // SAFETY: `uri` is a live C string.
    let ret = unsafe { vitasdk_sys::sceAppMgrLaunchAppByUri(0xFFFFF, uri.as_ptr()) };
    if ret < 0 {
        anyhow::bail!("couldn't launch {id} (0x{ret:08x})");
    }
    crate::data::settings::flush(); // the caller exits next
    Ok(())
}
#[cfg(not(target_os = "vita"))]
pub fn launch(titleid: &str) -> Result<()> {
    clean_title(titleid)?;
    anyhow::bail!("launching apps is only available on PS Vita")
}

/// Lets the app write into its own `ux0:app/<TITLEID>` folder, which the system
/// keeps mounted as `app0:` while it runs (the step VitaDB Downloader takes).
#[cfg(target_os = "vita")]
pub fn release_own_folder() {
    let mount = std::ffi::CString::new("app0:").expect("no interior nul");
    // EBUSY (0x80010010): something still holds a file in app0:, and writing the update would get EACCES.
    for _ in 0..10 {
        // SAFETY: `mount` is a live C string.
        let ret = unsafe { vitasdk_sys::sceAppMgrUmount(mount.as_ptr()) };
        super::log_file(&format!("sceAppMgrUmount(app0:) = 0x{ret:08x}"));
        if ret as u32 != 0x8001_0010 {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}
#[cfg(not(target_os = "vita"))]
pub fn release_own_folder() {}

/// Restarts into the freshly written eboot.
#[cfg(target_os = "vita")]
pub fn restart_self() -> Result<()> {
    let path = std::ffi::CString::new("app0:eboot.bin")?;
    crate::data::settings::flush();
    // SAFETY: `path` is a live C string; null means no arguments and no options.
    let ret = unsafe {
        vitasdk_sys::sceAppMgrLoadExec(path.as_ptr(), std::ptr::null(), std::ptr::null())
    };
    super::log_file(&format!("sceAppMgrLoadExec = 0x{ret:08x}"));
    // LoadExec only returns on failure; ask the shell to reopen us instead.
    launch("VITAFORGE")?;
    std::thread::sleep(std::time::Duration::from_millis(100));
    launch("VITAFORGE")
}
#[cfg(not(target_os = "vita"))]
pub fn restart_self() -> Result<()> {
    anyhow::bail!("restarting is only available on PS Vita")
}

/// Reboots the console so taiHEN reloads config.txt (kernel plugins only load at boot).
#[cfg(target_os = "vita")]
pub fn reboot() -> Result<()> {
    crate::data::settings::flush();
    super::log_file_synced("Rebooting to apply plugin changes");
    // Some consoles powered off and stayed off: go down at stock clocks, once the card has settled.
    crate::idle_clocks();
    std::thread::sleep(std::time::Duration::from_millis(500));
    // SAFETY: plain system call, takes no pointers.
    let ret = unsafe { vitasdk_sys::scePowerRequestColdReset() };
    super::log_file_synced(&format!("scePowerRequestColdReset = 0x{ret:08x}"));
    if ret >= 0 {
        // The request returns at once: hold the UI thread so nothing is drawn while the system goes down.
        std::thread::sleep(std::time::Duration::from_secs(10));
    }
    crate::boost_clocks();
    anyhow::bail!("the console didn't restart (0x{ret:08x})")
}
#[cfg(not(target_os = "vita"))]
pub fn reboot() -> Result<()> {
    anyhow::bail!("rebooting is only available on PS Vita")
}

/// Removes an installed app and its LiveArea bubble through the system promoter.
pub async fn uninstall(titleid: &str) -> Result<()> {
    let id = clean_title(titleid)?;
    super::log_file(&format!("Uninstall requested for {id}"));
    tokio::task::spawn_blocking(move || super::promoter::delete_package(&id)).await??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::clean_title;

    #[test]
    fn titles_are_nine_alphanumerics() {
        assert_eq!(clean_title(" nanosaur2 ").unwrap(), "NANOSAUR2");
        assert!(clean_title("short").is_err());
        assert!(clean_title("../../etc/x").is_err());
    }
}
