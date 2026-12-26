//! Keep a reason for the window and diagnostics, without copying network
//! errors, redirect URLs or text from the response into either one.

use super::UpdateError;
use crate::i18n::tr;
use std::io::{self, ErrorKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckProblem {
    Offline,
    NameLookup,
    AccessDenied,
    Refused,
    Reset,
    Timeout,
    Certificate,
    Tls,
    Http(u16),
    UnexpectedReply,
    Verification,
    Network,
}

impl CheckProblem {
    pub(super) fn request(error: ureq::Error) -> UpdateError {
        use ureq::Error;
        let reason = match error {
            Error::HostNotFound | Error::Timeout(ureq::Timeout::Resolve) => Self::NameLookup,
            Error::StatusCode(code) => Self::Http(code),
            Error::Timeout(_) => Self::Timeout,
            Error::Io(error) => Self::io(&error),
            Error::Rustls(error) => Self::tls(&error),
            Error::Tls(_) | Error::TlsRequired => Self::Tls,
            Error::Protocol(_) | Error::BodyExceedsLimit(_) | Error::LargeResponseHeader(..) => {
                Self::UnexpectedReply
            }
            _ => Self::Network,
        };
        UpdateError::Request(reason)
    }

    fn tls(error: &rustls::Error) -> Self {
        match error {
            rustls::Error::InvalidCertificate(_) | rustls::Error::NoCertificatesPresented => {
                Self::Certificate
            }
            _ => Self::Tls,
        }
    }

    fn io(error: &io::Error) -> Self {
        // A handshake during a read or write comes back inside io::Error.
        if let Some(tls) = error
            .get_ref()
            .and_then(|e| e.downcast_ref::<rustls::Error>())
        {
            return Self::tls(tls);
        }
        // Winsock can return a resolver code, or std can wrap the lookup
        // failure with a fixed prefix and the system's localised message.
        if matches!(error.raw_os_error(), Some(11001..=11004))
            || error
                .to_string()
                .starts_with("failed to lookup address information")
        {
            return Self::NameLookup;
        }
        match error.kind() {
            ErrorKind::NetworkDown | ErrorKind::NetworkUnreachable => Self::Offline,
            ErrorKind::ConnectionRefused => Self::Refused,
            ErrorKind::PermissionDenied => Self::AccessDenied,
            ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::BrokenPipe
            | ErrorKind::UnexpectedEof => Self::Reset,
            ErrorKind::TimedOut => Self::Timeout,
            _ => Self::Network,
        }
    }

    pub(super) fn of(error: &UpdateError) -> Self {
        match error {
            UpdateError::Request(problem) => *problem,
            UpdateError::BadManifest(_) => Self::UnexpectedReply,
            UpdateError::UnsafeDownload(_) | UpdateError::NotOffered => Self::Verification,
            _ => Self::Network,
        }
    }

    pub(crate) fn advice(self) -> &'static str {
        match self {
            Self::Offline => tr("Connect this PC to the internet to check for updates."),
            Self::NameLookup => tr("This PC can't find the update site by name, so try another network."),
            Self::AccessDenied | Self::Refused => tr("The update connection was refused, so try another network."),
            Self::Reset => tr("The update connection was interrupted, so try again or switch networks."),
            Self::Timeout => tr("The update site took too long to respond, so try again later."),
            Self::Certificate => tr("Check this PC's date and time because the update site's certificate couldn't be verified."),
            Self::Tls => tr("A secure connection to the update site failed, so try another network."),
            Self::Http(_) => tr("The update site returned an error, so try again later."),
            Self::UnexpectedReply | Self::Verification => tr("The update information couldn't be verified, so try again later."),
            Self::Network => tr("This PC couldn't reach the update site, so check your internet connection."),
        }
    }
}
