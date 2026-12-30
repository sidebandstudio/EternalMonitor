use super::{bound, bundled, toggle, Action};
use windows::core::{w, PCWSTR};
use windows::Win32::Devices::{DeviceAndDriverInstallation::*, Properties::*};

fn property(node: u32, key: &DEVPROPKEY, kind: DEVPROPTYPE) -> Result<Vec<u16>, ()> {
    let mut bytes = 0;
    let mut ty = DEVPROPTYPE::default();
    match unsafe { CM_Get_DevNode_PropertyW(node, key, &mut ty, None, &mut bytes, 0) } {
        CR_NO_SUCH_VALUE => return Ok(Vec::new()),
        CR_BUFFER_SMALL if bytes > 0 && bytes % 2 == 0 => {}
        _ => return Err(()),
    }
    let mut value = vec![0u16; bytes as usize / 2];
    let rc = unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            key,
            &mut ty,
            Some(value.as_mut_ptr().cast()),
            &mut bytes,
            0,
        )
    };
    if rc != CR_SUCCESS || ty != kind || bytes % 2 != 0 {
        return Err(());
    }
    value.truncate(bytes as usize / 2);
    Ok(value)
}

// GUID_DEVCLASS_DISPLAY. Enumerate at each invocation, including after a
// driver update. A non-present instance must never be turned back on.
fn adapters() -> Result<Vec<u16>, ()> {
    let class = w!("{4d36e968-e325-11ce-bfc1-08002be10318}");
    let flags = CM_GETIDLIST_FILTER_CLASS | CM_GETIDLIST_FILTER_PRESENT;
    for _ in 0..3 {
        let mut len = 0;
        if unsafe { CM_Get_Device_ID_List_SizeW(&mut len, class, flags) } != CR_SUCCESS {
            return Err(());
        }
        let mut ids = vec![0u16; len as usize];
        match unsafe { CM_Get_Device_ID_ListW(class, &mut ids, flags) } {
            CR_SUCCESS => return Ok(ids),
            CR_BUFFER_SMALL => continue,
            _ => break,
        }
    }
    Err(())
}

fn targets() -> Result<Vec<u32>, ()> {
    let ids = adapters()?;
    let mut targets = Vec::new();
    for id in ids
        .split_inclusive(|&c| c == 0)
        .take_while(|id| id.len() > 1)
    {
        let mut node = 0;
        // Each entry in the MULTI_SZ includes its terminating zero.
        if id.last() != Some(&0)
            || unsafe {
                CM_Locate_DevNodeW(&mut node, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL)
            } != CR_SUCCESS
        {
            return Err(());
        }
        if bundled(&property(
            node,
            &DEVPKEY_Device_HardwareIds,
            DEVPROP_TYPE_STRING_LIST,
        )?) {
            targets.push(node);
        }
    }
    Ok(targets)
}

fn status(node: u32) -> Result<(CM_DEVNODE_STATUS_FLAGS, u32), ()> {
    let mut status = CM_DEVNODE_STATUS_FLAGS::default();
    let mut problem = CM_PROB::default();
    if unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, node, 0) } != CR_SUCCESS {
        return Err(());
    }
    Ok((status, problem.0))
}

pub(super) fn run(action: Action) -> Result<i32, ()> {
    let start = std::time::Instant::now();
    Ok(toggle(action, targets()?, |node, action| match action {
        Action::Enable => {
            if unsafe { CM_Enable_DevNode(node, 0) } != CR_SUCCESS {
                return Err(());
            }
            let driver = bound(&property(
                node,
                &DEVPKEY_Device_DriverInfPath,
                DEVPROP_TYPE_STRING,
            )?);
            Ok((driver, status(node)?.1))
        }
        Action::Disable => {
            let problem = super::disable(
                || {
                    let flags = CM_DISABLE_PERSIST | CM_DISABLE_UI_NOT_OK;
                    if unsafe { CM_Disable_DevNode(node, flags) } != CR_SUCCESS {
                        return Err(());
                    }
                    Ok(status(node)?.1)
                },
                || start.elapsed(),
                || std::thread::sleep(std::time::Duration::from_millis(250)),
                || {
                    targets().is_ok_and(|present| present.contains(&node))
                        && matches!(status(node), Ok((flags, 0))
                            if flags.contains(DN_STARTED) && !flags.contains(DN_HAS_PROBLEM))
                },
            )?;
            Ok((true, problem))
        }
    }))
}
