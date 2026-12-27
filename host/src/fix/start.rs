//! The app's start in the middle of a graphics card change, before it asks
//! any graphics card for anything: a driver that ends the app there must not
//! keep it from getting its own card back.

use std::sync::atomic::{AtomicBool, Ordering};

use tracing::{info, warn};

use super::{Resume, ResumeStage};
use crate::gpu_preference::{save_change, Change, OwnValue};
use crate::relaunch::Reason;
use crate::settings::SettingsFile;

/// This start is the one that tries the other card.
static TRIES: AtomicBool = AtomicBool::new(false);

pub fn tries_the_card() -> bool {
    TRIES.load(Ordering::SeqCst)
}

/// Notes in settings.json that this start tries the other card. The next one
/// that finds this note puts the card back, and starts the app again on it,
/// but only with a new note: otherwise every start would do the same. True
/// when it did: this copy has to exit.
pub fn before_any_graphics() -> bool {
    let mut settings = SettingsFile::load();
    let Some(resume) = settings.fix_resume.clone() else {
        return false;
    };
    let note = |settings: &mut SettingsFile, stage| {
        settings.fix_resume = Some(Resume {
            stage,
            ..resume.clone()
        });
        settings.save()
    };
    match resume.stage {
        ResumeStage::Prove => {
            if note(&mut settings, ResumeStage::Proving).is_ok() {
                TRIES.store(true, Ordering::SeqCst);
            }
            false
        }
        ResumeStage::Proving => {
            warn!("EternalMonitor ended while it tried the other graphics card");
            if !resume.before.is_ours() {
                // It is back already, or the person picked a card since. This
                // start has that one: only the report is left.
                info!("The graphics card setting isn't the repair's any more: it stays");
                let _ = note(&mut settings, ResumeStage::Back);
                return false;
            }
            let back = put_back(&mut settings, &resume)
                .and_then(|()| note(&mut settings, ResumeStage::Back))
                .and_then(|()| crate::relaunch::hand_over_now(Reason::GraphicsCard));
            match back {
                Ok(()) => info!("The graphics card is back, and EternalMonitor starts again"),
                Err(ref error) => warn!(%error, "The graphics card couldn't go back yet"),
            }
            back.is_ok()
        }
        ResumeStage::Back => false,
    }
}

fn put_back(settings: &mut SettingsFile, resume: &Resume) -> Result<(), String> {
    let mut record = settings.gpu_switch.clone();
    save_change(
        &mut OwnValue::new()?,
        &mut record,
        &Change::Restore(resume.before.value.clone()),
        resume.before.switch.clone(),
        |record| {
            settings.gpu_switch = record.clone();
            // The card goes back also when this can't be saved.
            let _ = settings.save();
            Ok(())
        },
    )
}
