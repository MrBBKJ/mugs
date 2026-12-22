//! The RDPDR static channel: what of this computer the server may use as its own devices,
//! smart cards ([`crate::cards`]) and shared folders ([`crate::drives`]). Only what the user
//! turned on for the host is announced.

use std::sync::Arc;

use ironrdp_rdpdr::Rdpdr;
use ironrdp_rdpdr::backend::RdpdrBackend;
use ironrdp_rdpdr::pdu::efs::{
    DeviceControlRequest, ServerDeviceAnnounceResponse, ServerDriveIoRequest,
};
use ironrdp_rdpdr::pdu::esc::{ScardCall, ScardIoCtlCode};
use ironrdp_svc::SvcMessage;

use crate::cards::Cards;
use crate::drives::Drives;

/// The smart card device; folders follow from [`crate::drives::FIRST_DEVICE`].
const CARDS_DEVICE: u32 = 1;

#[derive(Debug)]
pub struct Devices {
    cards: Option<Cards>,
    drives: Option<Drives>,
}

ironrdp_core::impl_as_any!(Devices);

impl Devices {
    /// The hosts file was locked: cards are reset, open files closed.
    pub fn lock(&mut self) {
        if let Some(cards) = &mut self.cards {
            cards.lock();
        }
        if let Some(drives) = &self.drives {
            drives.lock();
        }
    }
}

impl RdpdrBackend for Devices {
    fn reset(&mut self) -> ironrdp_pdu::PduResult<()> {
        if let Some(drives) = &mut self.drives {
            drives.reset();
        }
        self.cards.as_mut().map_or(Ok(()), RdpdrBackend::reset)
    }

    fn restore_drive(&mut self, _: u32) -> ironrdp_pdu::PduResult<()> {
        Ok(())
    }

    /// The server refused a folder.
    fn remove_drive(&mut self, device_id: u32) -> ironrdp_pdu::PduResult<Vec<SvcMessage>> {
        if let Some(drives) = &mut self.drives {
            drives.remove(device_id);
        }
        Ok(Vec::new())
    }

    fn handle_server_device_announce_response(
        &mut self,
        _: ServerDeviceAnnounceResponse,
    ) -> ironrdp_pdu::PduResult<()> {
        Ok(())
    }

    fn handle_scard_call(
        &mut self,
        req: DeviceControlRequest<ScardIoCtlCode>,
        call: ScardCall,
    ) -> ironrdp_pdu::PduResult<Vec<SvcMessage>> {
        match &mut self.cards {
            Some(cards) => cards.handle_scard_call(req, call),
            None => Ok(Vec::new()),
        }
    }

    fn handle_drive_io_request(
        &mut self,
        req: ServerDriveIoRequest,
    ) -> ironrdp_pdu::PduResult<Vec<SvcMessage>> {
        if let Some(drives) = &self.drives {
            drives.submit(req);
        }
        Ok(Vec::new())
    }

    fn poll_deferred_messages(&mut self) -> ironrdp_pdu::PduResult<Vec<SvcMessage>> {
        let mut out = match &mut self.cards {
            Some(cards) => cards.poll_deferred_messages()?,
            None => Vec::new(),
        };
        if let Some(drives) = &self.drives {
            out.extend(drives.take());
        }
        Ok(out)
    }
}

/// RDPDR, with these devices or with none; a PDU it cannot process is dropped (answered, when
/// it is a request about a folder) instead of failing the whole session.
#[derive(Debug)]
pub struct SafeRdpdr(Rdpdr);

impl SafeRdpdr {
    pub fn new(cards: Option<Cards>, drives: Option<Drives>) -> Self {
        let has_cards = cards.is_some();
        let shared = drives.as_ref().map(Drives::announced);
        let backend = Box::new(Devices { cards, drives });
        let mut channel = Rdpdr::new(backend, "mugs".into());
        if has_cards {
            channel = channel.with_smartcard(CARDS_DEVICE);
        }
        if let Some(shared) = shared {
            channel = channel.with_drives(Some(shared));
        }
        Self(channel)
    }

    fn devices(&mut self) -> Option<&mut Devices> {
        self.0.downcast_backend_mut::<Devices>()
    }

    /// The smart card side, when this channel has one.
    #[cfg(test)]
    pub fn cards(&mut self) -> Option<&mut Cards> {
        self.devices()?.cards.as_mut()
    }

    pub fn lock(&mut self) {
        if let Some(devices) = self.devices() {
            devices.lock();
        }
    }

    /// Answers requests about folders that never reach the channel (too large).
    pub fn refuser(&mut self) -> Option<Arc<crate::drives::Refuser>> {
        self.devices()?.drives.as_ref().map(Drives::refuser)
    }

    /// Offers the server no device of this computer.
    pub fn empty() -> Self {
        let none = Box::new(ironrdp_rdpdr::backend::noop::NoopRdpdrBackend);
        Self(Rdpdr::new(none, "mugs".into()))
    }
}

ironrdp_core::impl_as_any!(SafeRdpdr);

impl ironrdp_svc::SvcProcessor for SafeRdpdr {
    fn channel_name(&self) -> ironrdp_pdu::gcc::ChannelName {
        self.0.channel_name()
    }
    fn compression_condition(&self) -> ironrdp_svc::CompressionCondition {
        self.0.compression_condition()
    }
    fn start(&mut self) -> ironrdp_pdu::PduResult<Vec<SvcMessage>> {
        self.0.start()
    }
    fn process(&mut self, payload: &[u8]) -> ironrdp_pdu::PduResult<Vec<SvcMessage>> {
        match self.0.process(payload) {
            Ok(out) => Ok(out),
            Err(e) => {
                eprintln!("rdpdr: skipped a PDU: {}", crate::error_chain(&e));
                if let Some(refuser) = self.refuser() {
                    refuser.refuse(payload);
                }
                Ok(Vec::new())
            }
        }
    }
}

impl ironrdp_svc::SvcClientProcessor for SafeRdpdr {}

/// The frame with the answers that are ready, if any.
pub fn replies(
    stage: &mut ironrdp_session::ActiveStage,
) -> ironrdp_session::SessionResult<Vec<ironrdp_session::ActiveStageOutput>> {
    let Some(Ok(messages)) = stage
        .get_svc_processor_mut::<SafeRdpdr>()
        .map(|r| r.0.poll_deferred_messages())
    else {
        return Ok(Vec::new());
    };
    if messages.is_empty() {
        return Ok(Vec::new());
    }
    let frame = stage.process_svc_processor_messages(ironrdp_svc::SvcProcessorMessages::<
        SafeRdpdr,
    >::new(messages))?;
    Ok(vec![ironrdp_session::ActiveStageOutput::ResponseFrame(
        frame,
    )])
}
