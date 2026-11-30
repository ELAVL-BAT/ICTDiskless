//! PXE and iPXE client classification and boot file selection (§9.2.3–9.2.4, RFC 4578).

use crate::options::OPT_IPXE_ENCAP;
use crate::packet::DhcpPacket;
use std::net::Ipv4Addr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientArch {
    Bios,
    EfiIa32,
    EfiX64,
    EfiX64Http,
    Other(u16),
}

impl ClientArch {
    #[must_use]
    pub const fn from_u16(code: u16) -> Self {
        match code {
            0x0000 => Self::Bios,
            0x0006 => Self::EfiIa32,
            0x0007 | 0x0009 => Self::EfiX64,
            0x0010 => Self::EfiX64Http,
            other => Self::Other(other),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientClassification {
    pub is_pxe: bool,
    pub is_ipxe: bool,
    pub arch: Option<ClientArch>,
    pub uuid: Option<Vec<u8>>,
}

const IPXE_SUBOPT_ISCSI: u8 = 17;
const IPXE_SUBOPT_HTTP: u8 = 19;

fn ipxe_encap_supports_http_and_iscsi(encap: &[u8]) -> bool {
    let mut has_iscsi = false;
    let mut has_http = false;
    let mut i = 0;
    while i < encap.len() {
        let code = encap[i];
        i += 1;
        if code == 0 {
            continue;
        }
        if code == 255 {
            break;
        }
        let Some(&len) = encap.get(i) else {
            break;
        };
        i += 1;
        let len = usize::from(len);
        let Some(data) = encap.get(i..i + len) else {
            break;
        };
        i += len;
        let enabled = data.iter().any(|&b| b != 0);
        if code == IPXE_SUBOPT_ISCSI && enabled {
            has_iscsi = true;
        } else if code == IPXE_SUBOPT_HTTP && enabled {
            has_http = true;
        }
    }
    has_iscsi && has_http
}

/// Classifies a DHCP request by inspecting options 60, 77, 175, 93, and 97.
#[must_use]
pub fn classify(pkt: &DhcpPacket) -> ClientClassification {
    let is_pxe = pkt
        .options
        .vendor_class_str()
        .is_some_and(|v| v.starts_with("PXEClient"));
    let is_ipxe = match pkt.options.get(OPT_IPXE_ENCAP) {
        Some(encap) => ipxe_encap_supports_http_and_iscsi(encap),
        None => pkt.options.contains_user_class("iPXE"),
    };
    let arch = pkt.options.client_arch().map(ClientArch::from_u16);
    let uuid = pkt.options.client_uuid().map(<[u8]>::to_vec);

    ClientClassification {
        is_pxe,
        is_ipxe,
        arch,
        uuid,
    }
}

/// Selects the boot filename/URL for a classified client per §9.2.4.
#[must_use]
pub fn select_boot_file(
    class: &ClientClassification,
    bind_ip: Ipv4Addr,
    http_boot_port: u16,
    use_ipxe_efi_fallback: bool,
) -> Option<String> {
    if class.is_ipxe {
        return Some(format!("http://{bind_ip}:{http_boot_port}/boot.ipxe"));
    }
    if !class.is_pxe {
        return None;
    }
    match class.arch {
        Some(ClientArch::Bios) => Some("undionly.kpxe".to_string()),
        Some(ClientArch::EfiX64) => Some(if use_ipxe_efi_fallback {
            "ipxe.efi".to_string()
        } else {
            "snponly.efi".to_string()
        }),
        Some(ClientArch::EfiX64Http) => {
            Some(format!("http://{bind_ip}:{http_boot_port}/boot.ipxe"))
        }
        Some(ClientArch::EfiIa32) | Some(ClientArch::Other(_)) | None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::{OPT_CLIENT_ARCH, OPT_USER_CLASS, OPT_VENDOR_CLASS_ID};

    fn make_req() -> DhcpPacket {
        DhcpPacket {
            op: 1,
            htype: 1,
            hlen: 6,
            hops: 0,
            xid: 1,
            secs: 0,
            flags: 0x8000,
            ciaddr: Ipv4Addr::UNSPECIFIED,
            yiaddr: Ipv4Addr::UNSPECIFIED,
            siaddr: Ipv4Addr::UNSPECIFIED,
            giaddr: Ipv4Addr::UNSPECIFIED,
            chaddr: [0; 16],
            sname: [0; 64],
            file: [0; 128],
            options: Default::default(),
        }
    }

    #[test]
    fn classifies_pxe_bios_uefi_and_ipxe() {
        let server = Ipv4Addr::new(172, 30, 1, 18);

        let mut bios = make_req();
        bios.options
            .set_str(OPT_VENDOR_CLASS_ID, "PXEClient:Arch:00000:UNDI:002001");
        bios.options.set(OPT_CLIENT_ARCH, vec![0x00, 0x00]);
        let c = classify(&bios);
        assert_eq!(
            select_boot_file(&c, server, 8080, false).as_deref(),
            Some("undionly.kpxe")
        );

        let mut uefi = make_req();
        uefi.options
            .set_str(OPT_VENDOR_CLASS_ID, "PXEClient:Arch:00007:UNDI:003016");
        uefi.options.set(OPT_CLIENT_ARCH, vec![0x00, 0x07]);
        let c = classify(&uefi);
        assert_eq!(
            select_boot_file(&c, server, 8080, false).as_deref(),
            Some("snponly.efi")
        );

        let mut ipxe = uefi;
        ipxe.options.set_str(OPT_USER_CLASS, "iPXE");
        let c = classify(&ipxe);
        assert_eq!(
            select_boot_file(&c, server, 8080, false).as_deref(),
            Some("http://172.30.1.18:8080/boot.ipxe")
        );
    }

    #[test]
    fn ignores_non_pxe_clients() {
        let req = make_req();
        let c = classify(&req);
        assert!(!c.is_pxe && !c.is_ipxe);
        assert_eq!(
            select_boot_file(&c, Ipv4Addr::new(172, 30, 1, 18), 8080, false),
            None
        );
    }

    #[test]
    fn chainloads_undionly_when_minimal_ipxe_lacks_http_or_iscsi() {
        let server = Ipv4Addr::new(172, 30, 1, 18);

        // Built-in VirtualBox iPXE ROM sends user-class "iPXE" and option 175 without iSCSI (17) or HTTP (19).
        let mut vbox_ipxe = make_req();
        vbox_ipxe
            .options
            .set_str(OPT_VENDOR_CLASS_ID, "PXEClient:Arch:00000:UNDI:002001");
        vbox_ipxe.options.set(OPT_CLIENT_ARCH, vec![0x00, 0x00]);
        vbox_ipxe.options.set_str(OPT_USER_CLASS, "iPXE");
        vbox_ipxe
            .options
            .set(OPT_IPXE_ENCAP, vec![33, 1, 1, 34, 1, 1, 255]);

        let c = classify(&vbox_ipxe);
        assert!(c.is_pxe);
        assert!(!c.is_ipxe);
        assert_eq!(
            select_boot_file(&c, server, 8080, false).as_deref(),
            Some("undionly.kpxe")
        );

        // Full custom iPXE advertises both iSCSI (17) and HTTP (19) in option 175.
        let mut full_ipxe = vbox_ipxe;
        full_ipxe
            .options
            .set(OPT_IPXE_ENCAP, vec![17, 1, 1, 19, 1, 1, 255]);

        let c = classify(&full_ipxe);
        assert!(c.is_ipxe);
        assert_eq!(
            select_boot_file(&c, server, 8080, false).as_deref(),
            Some("http://172.30.1.18:8080/boot.ipxe")
        );
    }
}
