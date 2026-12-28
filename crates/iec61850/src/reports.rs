//! Dedicated live report control block operations on the existing MMS association.
use super::{Client, Error, ffi};
use ffi::RcbWrite;
pub use ffi::{Deliveries, Inclusion, Report};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Block {
    pub reference: String,
    pub buffered: bool,
    pub rpt_id: String,
    pub dataset: String,
    pub conf_rev: u32,
    pub entry_id: Option<String>,
    pub entry_time_ms: Option<u64>,
    pub enabled: bool,
    pub reserved: Option<bool>,
    pub resv_tms: Option<i16>,
    pub owner: Option<String>,
    pub triggers: u32,
    pub options: u32,
    pub buf_ms: u32,
    pub integrity_ms: u32,
    pub members: Vec<String>,
    pub unavailable: Option<String>,
}

fn token(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.len() <= 64
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

// Accept only complete LN.RP.name and LN.BR.name paths, never attributes.
// The C library maps dots to '$' and truncates MMS item IDs past 64 bytes.
fn kind(reference: &str) -> Option<bool> {
    let (domain, item) = reference.split_once('/')?;
    let mut names = item.split('.');
    let node = names.next()?;
    let buffered = match names.next()? {
        "RP" => false,
        "BR" => true,
        _ => return None,
    };
    (token(domain)
        && item.len() <= 64
        && token(node)
        && token(names.next()?)
        && names.next().is_none())
    .then_some(buffered)
}

fn valid_dataset(reference: &str) -> bool {
    let Some((domain, item)) = reference.split_once('/') else {
        return false;
    };
    let Some((node, name)) = item.split_once('$') else {
        return false;
    };
    token(domain) && item.len() <= 64 && token(node) && token(name)
}

impl Block {
    fn refusal(&self) -> Option<String> {
        let reason = if self.enabled {
            "Block already enabled"
        } else if self.owner.is_none() {
            "Owner unavailable. Reservation cannot be verified"
        } else if self.buffered && self.resv_tms.is_none() {
            "ResvTms unavailable. Reservation cannot be verified"
        } else if self.reserved == Some(true)
            || self.resv_tms.is_some_and(|t| t != 0)
            || self.owner.as_ref().is_some_and(|s| !s.is_empty())
        {
            "Block reserved or preassigned"
        } else if self.reference.split_once('/')?.1.len() + 8 > 64 {
            "RCB attribute exceeds the MMS identifier limit"
        } else if self.rpt_id.is_empty() || self.rpt_id.len() > 129 || !self.rpt_id.is_ascii() {
            "Missing or unsupported RptID"
        } else if !valid_dataset(&self.dataset) || self.members.is_empty() {
            "Missing or unsupported live dataset"
        } else {
            return None;
        };
        Some(reason.into())
    }
}

impl Client {
    /// Scan bounded, paginated name lists. Never synthesize a target from SCL.
    pub fn report_blocks(&mut self) -> Result<Vec<String>, Error> {
        let mut budget = 512;
        let mut names = |domain: Option<&str>| {
            let mut all = Vec::new();
            loop {
                if budget == 0 {
                    return Err(Error("Report discovery exceeded 512 pages".into()));
                }
                budget -= 1;
                let cursor = all.last().map(String::as_str);
                let page = match domain {
                    Some(ld) => self.variables(ld, cursor)?,
                    None => self.domains(cursor)?,
                };
                all.extend(page.names);
                if !page.more {
                    return Ok(all);
                }
            }
        };
        let mut blocks = BTreeSet::new();
        for domain in names(None)? {
            for variable in names(Some(&domain))? {
                let mut parts = variable.split('$');
                let (Some(node), Some(fc @ ("BR" | "RP")), Some(name)) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    continue;
                };
                let reference = format!("{domain}/{node}.{fc}.{name}");
                if kind(&reference).is_some() {
                    blocks.insert(reference);
                    if blocks.len() > 1024 {
                        return Err(Error("More than 1024 report blocks".into()));
                    }
                }
            }
        }
        Ok(blocks.into_iter().collect())
    }

    pub fn inspect_block(&mut self, reference: &str) -> Result<Block, Error> {
        let buffered = kind(reference).ok_or_else(|| Error("Invalid RCB reference".into()))?;
        let r = self.native.pin_mut().rcb(reference, false)?;
        let directory = if valid_dataset(&r.dataset) {
            self.native.pin_mut().directory(&r.dataset)
        } else {
            Ok(Vec::new())
        };
        let failure = directory
            .as_ref()
            .err()
            .map(|e| format!("Dataset directory unavailable. {e}"));
        let mut block = Block {
            reference: reference.into(),
            buffered,
            rpt_id: r.rpt_id,
            dataset: r.dataset,
            conf_rev: r.conf_rev,
            entry_id: buffered.then_some(r.entry_id),
            entry_time_ms: buffered.then_some(r.entry_time_ms),
            enabled: r.enabled,
            reserved: (!buffered).then_some(r.reserved),
            resv_tms: r.has_resv_tms.then_some(r.resv_tms),
            owner: r.has_owner.then_some(r.owner),
            triggers: r.triggers,
            options: r.options,
            buf_ms: r.buf_ms,
            integrity_ms: r.integrity_ms,
            members: directory.unwrap_or_default(),
            unavailable: None,
        };
        block.unavailable = failure.or_else(|| block.refusal());
        Ok(block)
    }
}

// Owned by exactly one Client. Never persisted or transferred across reconnects.
pub(crate) struct Lease {
    reference: String,
    owner: String,
    enabled: bool,
}

impl Block {
    fn settings_match(&self, r: &ffi::Rcb) -> bool {
        self.rpt_id == r.rpt_id
            && self.dataset == r.dataset
            && self.conf_rev == r.conf_rev
            && self.triggers == r.triggers
            && self.options == r.options
            && self.buf_ms == r.buf_ms
            && self.integrity_ms == r.integrity_ms
    }
}

fn held(reference: &str, r: &ffi::Rcb) -> bool {
    r.has_owner
        && r.local_owner
        && !r.owner.is_empty()
        && if reference.contains(".BR.") {
            r.has_resv_tms && r.resv_tms == 30
        } else {
            r.reserved
        }
}

impl Client {
    pub fn cleanup_uncertain(&self) -> bool {
        self.uncertain
    }

    pub fn take_reports(&mut self) -> Deliveries {
        self.native.pin_mut().deliveries()
    }

    /// Require a live snapshot. Re-read the directory and finally the RCB
    /// itself to catch changes between inspection and explicit consent.
    pub fn start_reporting(&mut self, expected: &Block) -> Result<Block, Error> {
        if self.lease.is_some() || self.uncertain {
            return Err(Error(
                "An active or unresolved report reservation exists".into(),
            ));
        }
        let reference = &expected.reference;
        if kind(reference) != Some(expected.buffered)
            || expected.refusal().is_some()
            || expected.unavailable.is_some()
        {
            return Err(Error("Block unavailable for monitoring".into()));
        }
        if self.native.pin_mut().directory(&expected.dataset)? != expected.members {
            return Err(Error("Dataset changed. Inspect again".into()));
        }
        let current = self.native.pin_mut().rcb(reference, false)?;
        if !expected.settings_match(&current)
            || current.enabled
            || !current.has_owner
            || !current.owner.is_empty()
            || current.reserved
            || (expected.buffered && (!current.has_resv_tms || current.resv_tms != 0))
        {
            return Err(Error("Report block changed or busy. Inspect again".into()));
        }

        // A lost acknowledgement does not establish ownership. Never issue
        // compensating writes unless the device confirmed our reservation.
        self.uncertain = true;
        if !self
            .native
            .pin_mut()
            .set_rcb(reference, RcbWrite::Reserve)?
        {
            self.uncertain = false;
            return Err(Error("Reservation denied or busy".into()));
        }
        let actual = self.native.pin_mut().rcb(reference, true)?;
        if !held(reference, &actual) || actual.enabled {
            return Err(Error("Reservation ownership unconfirmed".into()));
        }
        self.lease = Some(Lease {
            reference: reference.clone(),
            owner: actual.owner.clone(),
            enabled: false,
        });
        self.uncertain = false;
        match self.enable(expected, &actual) {
            Ok(block) => Ok(block),
            Err(error) => {
                let cleanup = self.stop_reporting();
                self.take_reports();
                match cleanup {
                    Ok(()) => Err(error),
                    Err(reason) => Err(Error(format!("{error}. Cleanup failed. {reason}"))),
                }
            }
        }
    }

    fn enable(&mut self, expected: &Block, reserved: &ffi::Rcb) -> Result<Block, Error> {
        if !expected.settings_match(reserved) {
            return Err(Error("Report settings changed during reservation".into()));
        }
        self.take_reports();
        self.native.pin_mut().listen(&expected.rpt_id)?;
        let reference = &expected.reference;
        if !self.native.pin_mut().set_rcb(reference, RcbWrite::Enable)? {
            return Err(Error("Enable denied".into()));
        }
        self.lease.as_mut().unwrap().enabled = true;
        let actual = self.native.pin_mut().rcb(reference, false)?;
        if !held(reference, &actual)
            || actual.owner != reserved.owner
            || !actual.enabled
            || !expected.settings_match(&actual)
        {
            return Err(Error("Enabled block verification failed".into()));
        }
        let mut block = expected.clone();
        block.enabled = true;
        block.owner = Some(actual.owner);
        block.reserved = (!block.buffered).then_some(actual.reserved);
        block.resv_tms = actual.has_resv_tms.then_some(actual.resv_tms);
        block.entry_id = block.buffered.then_some(actual.entry_id);
        block.entry_time_ms = block.buffered.then_some(actual.entry_time_ms);
        block.unavailable = block.refusal();
        Ok(block)
    }

    /// Stop once. A failed cleanup leaves the association inspection-only.
    pub fn stop_reporting(&mut self) -> Result<(), Error> {
        let lease = self
            .lease
            .take()
            .ok_or_else(|| Error("No active report subscription".into()))?;
        self.uncertain = true;
        let result = self.release(lease);
        self.native.pin_mut().listen("")?;
        self.uncertain = result.is_err();
        result
    }

    fn release(&mut self, lease: Lease) -> Result<(), Error> {
        let reference = &lease.reference;
        let verify = |r: &ffi::Rcb| {
            if !held(reference, r) || r.owner != lease.owner {
                Err(Error("Report reservation ownership changed".into()))
            } else {
                Ok(())
            }
        };
        let mut r = self.native.pin_mut().rcb(reference, true)?;
        verify(&r)?;
        if r.enabled {
            if !lease.enabled
                || !self
                    .native
                    .pin_mut()
                    .set_rcb(reference, RcbWrite::Disable)?
            {
                return Err(Error("Disable refused or unconfirmed".into()));
            }
            r = self.native.pin_mut().rcb(reference, true)?;
            verify(&r)?;
        }
        if r.enabled
            || !self
                .native
                .pin_mut()
                .set_rcb(reference, RcbWrite::Release)?
        {
            return Err(Error("Release refused or unconfirmed".into()));
        }
        let r = self.native.pin_mut().rcb(reference, true)?;
        if !r.has_owner
            || !r.owner.is_empty()
            || r.enabled
            || r.reserved
            || (reference.contains(".BR.") && (!r.has_resv_tms || r.resv_tms != 0))
        {
            return Err(Error("Block release could not be verified".into()));
        }
        Ok(())
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if self.lease.is_some() {
            let _ = self.stop_reporting();
        }
    }
}
