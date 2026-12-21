//! Pure-Rust USB Token PKCS#11 discovery, certificate enumeration, signature box geometry,
//! and incremental CMS/PKCS#7 visible PDF signing (Viettel, VNPT, BKAV, Bit4id / Ban Cơ yếu).

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use cms::cert::CertificateChoices;
use cms::content_info::{CmsVersion, ContentInfo};
use cms::signed_data::{
    CertificateSet, EncapsulatedContentInfo, SignedData, SignerIdentifier, SignerInfo,
};
use const_oid::ObjectIdentifier;
use cryptoki::context::{CInitializeArgs, Pkcs11};
use cryptoki::mechanism::Mechanism;
use cryptoki::object::{Attribute, AttributeType, ObjectClass};
use cryptoki::session::UserType;
use cryptoki::slot::Slot;
use cryptoki::types::AuthPin;
use der::asn1::{OctetString, SetOfVec, UtcTime};
use der::{Any, Decode, Encode, Tag};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use image::GenericImageView;
use lopdf::{Object, Stream, dictionary};
use sha2::{Digest, Sha256};
use spki::AlgorithmIdentifierOwned;
use x509_cert::Certificate;
use x509_cert::attr::Attribute as CmsAttribute;

use crate::pdf_engine::{
    self, PdfRect, embed_image_xobject, lopdf_page_box_and_rotation, ui_rect_to_pdf_rect,
};

pub type SignatureBox = [f32; 4]; // [llx, lly, urx, ury] in native PDF points

#[derive(Debug, Clone)]
pub struct TokenInfo {
    pub label: String,
    pub manufacturer: String,
    pub serial: String,
    pub slot_id: u64,
}

impl TokenInfo {
    pub fn display_name(&self) -> String {
        let mut parts = Vec::new();
        if !self.manufacturer.is_empty() {
            parts.push(self.manufacturer.as_str());
        }
        if !self.label.is_empty() {
            parts.push(self.label.as_str());
        }
        if !self.serial.is_empty() {
            parts.push(self.serial.as_str());
        }
        if parts.is_empty() {
            format!("USB Token (Slot {})", self.slot_id)
        } else {
            parts.join(" - ")
        }
    }
}

#[derive(Debug, Clone)]
pub struct TokenCertificate {
    pub display_name: String,
    pub cert_id: Vec<u8>,
    pub der_bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextMatchMode {
    First,
    Last,
    All,
}

// ============================================================================
// PKCS#11 Library Discovery (ported from V1.4/rust/digital-signing-rs + Linux)
// ============================================================================

fn match_provider(base_lower: &str) -> Option<&'static str> {
    match base_lower {
        "vnptca_p11_v8.dll" | "libvnptca_p11_v8.so" => Some("VNPT"),
        "viettel-ca_v6.dll" | "libviettel-ca_v6.so" => Some("Viettel"),
        "bkavca_p11.dll" | "bkavca.dll" | "bkavp11.dll" | "libbkavca_p11.so" => Some("BKAV"),
        "bit4xpki.dll" | "bit4idpkcs11.dll" | "libbit4xpki.so" | "libbit4ipki.so" => {
            Some("Ban Cơ yếu Chính phủ (Bit4id)")
        }
        _ => {
            if base_lower.contains("bkav")
                && (base_lower.contains("p11") || base_lower.contains("pkcs"))
            {
                Some("BKAV")
            } else if base_lower.contains("vnpt")
                && (base_lower.contains("p11") || base_lower.contains("pkcs"))
            {
                Some("VNPT")
            } else if base_lower.contains("viettel")
                && (base_lower.contains("p11") || base_lower.contains("pkcs"))
            {
                Some("Viettel")
            } else if base_lower.contains("bit4") && base_lower.contains("pki") {
                Some("Ban Cơ yếu Chính phủ (Bit4id)")
            } else {
                None
            }
        }
    }
}

fn is_pkcs11_module_file(name: &str) -> bool {
    if name.starts_with('.') {
        return false;
    }
    let low = name.to_ascii_lowercase();
    #[cfg(windows)]
    {
        low.ends_with(".dll")
    }
    #[cfg(not(windows))]
    {
        low.ends_with(".so") || low.contains(".so.")
    }
}

fn scan_dir(dir: &Path, recursive: bool, found: &mut BTreeMap<String, (String, String)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            if recursive && !name.starts_with('.') {
                scan_dir(&path, true, found);
            }
            continue;
        }
        if !is_pkcs11_module_file(&name) {
            continue;
        }
        let base_lower = name.to_lowercase();
        if let Some(provider) = match_provider(&base_lower) {
            let path_str = path.to_string_lossy().into_owned();
            let key = path_str.to_lowercase();
            found.insert(key, (provider.to_owned(), path_str));
        }
    }
}

/// Discover installed USB Token PKCS#11 modules on Windows and Linux.
pub fn discover_pkcs11_libraries() -> Vec<(String, String)> {
    let mut directories: Vec<(PathBuf, bool)> = Vec::new();

    #[cfg(windows)]
    {
        let is_64_bit = std::mem::size_of::<usize>() == 8;
        let windows_dir = env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_owned());
        let program_files = env::var(if is_64_bit {
            "ProgramFiles"
        } else {
            "ProgramFiles(x86)"
        })
        .unwrap_or_else(|_| {
            if is_64_bit {
                r"C:\Program Files".to_owned()
            } else {
                r"C:\Program Files (x86)".to_owned()
            }
        });
        let sys_subdir = if is_64_bit { "System32" } else { "SysWOW64" };
        directories.extend([
            (PathBuf::from(&windows_dir).join(sys_subdir), false),
            (PathBuf::from(&program_files).join("BKAV"), false),
            (PathBuf::from(&program_files).join("VNPT"), false),
            (PathBuf::from(&program_files).join("Viettel"), false),
            (PathBuf::from(&program_files).join("Bit4id"), true),
        ]);
        if let Ok(local_app_data) = env::var("LOCALAPPDATA")
            && !local_app_data.is_empty()
        {
            directories.push((
                PathBuf::from(local_app_data).join("Programs").join("Bit4id"),
                true,
            ));
        }
    }

    #[cfg(not(windows))]
    {
        directories.extend([
            (PathBuf::from("/usr/lib"), false),
            (PathBuf::from("/usr/lib/x86_64-linux-gnu"), false),
            (PathBuf::from("/usr/lib64"), false),
            (PathBuf::from("/usr/local/lib"), false),
            (PathBuf::from("/opt/bit4id"), true),
        ]);
    }

    let mut found: BTreeMap<String, (String, String)> = BTreeMap::new();
    for (dir, recursive) in &directories {
        if dir.is_dir() {
            scan_dir(dir, *recursive, &mut found);
        }
    }

    let mut results: Vec<(String, String)> = found.into_values().collect();
    results.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
    });
    results
}

// ============================================================================
// PKCS#11 Token & Certificate Access (`cryptoki`)
// ============================================================================

fn init_pkcs11(lib_path: &str) -> Result<Pkcs11> {
    let ctx = Pkcs11::new(lib_path)
        .map_err(|e| anyhow!("Không thể nạp thư viện PKCS#11 '{lib_path}': {e}"))?;
    ctx.initialize(CInitializeArgs::OsThreads)
        .map_err(|e| anyhow!("Không thể khởi tạo PKCS#11 '{lib_path}': {e}"))?;
    Ok(ctx)
}

pub fn list_token_devices(lib_path: &str) -> Result<Vec<TokenInfo>> {
    let ctx = init_pkcs11(lib_path)?;
    let slots = ctx
        .get_slots_with_token()
        .map_err(|e| anyhow!("Không thể liệt kê USB Token từ '{lib_path}': {e}"))?;
    let mut out = Vec::new();
    for slot in slots {
        if let Ok(info) = ctx.get_token_info(slot) {
            out.push(TokenInfo {
                label: info.label().trim().to_owned(),
                manufacturer: info.manufacturer_id().trim().to_owned(),
                serial: info.serial_number().trim().to_owned(),
                slot_id: slot.id(),
            });
        }
    }
    Ok(out)
}

fn find_matching_slot(ctx: &Pkcs11, token_info: Option<&TokenInfo>) -> Result<Slot> {
    let slots = ctx
        .get_slots_with_token()
        .map_err(|e| anyhow!("Không tìm thấy USB Token: {e}"))?;
    if let Some(target) = token_info {
        for slot in &slots {
            if slot.id() == target.slot_id {
                return Ok(*slot);
            }
            if let Ok(info) = ctx.get_token_info(*slot)
                && info.serial_number().trim() == target.serial
            {
                return Ok(*slot);
            }
        }
    }
    slots
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("Không phát hiện USB Token nào đang cắm."))
}

pub fn list_token_certificates(
    lib_path: &str,
    user_pin: &str,
    token_info: Option<&TokenInfo>,
) -> Result<Vec<TokenCertificate>> {
    let ctx = init_pkcs11(lib_path)?;
    let slot = find_matching_slot(&ctx, token_info)?;
    let session = ctx
        .open_ro_session(slot)
        .map_err(|e| anyhow!("Không thể mở phiên USB Token: {e}"))?;
    let pin = AuthPin::new(user_pin.to_owned());
    session
        .login(UserType::User, Some(&pin))
        .map_err(|e| anyhow!("Đăng nhập USB Token thất bại (kiểm tra lại mã PIN): {e}"))?;

    let handles = session
        .find_objects(&[
            Attribute::Class(ObjectClass::CERTIFICATE),
            Attribute::Token(true),
        ])
        .map_err(|e| anyhow!("Không thể đọc danh sách chứng thư trên token: {e}"))?;

    let mut certs = Vec::new();
    for handle in handles {
        let attrs = session
            .get_attributes(handle, &[AttributeType::Id, AttributeType::Value])
            .unwrap_or_default();
        let mut cert_id = Vec::new();
        let mut der_bytes = Vec::new();
        for attr in attrs {
            match attr {
                Attribute::Id(id) => cert_id = id,
                Attribute::Value(v) => der_bytes = v,
                _ => {}
            }
        }
        if der_bytes.is_empty() || cert_id.is_empty() {
            continue;
        }
        let display_name = if let Ok(cert) = Certificate::from_der(&der_bytes) {
            let subj = cert.tbs_certificate.subject.to_string();
            let ser = hex::encode_upper(cert.tbs_certificate.serial_number.as_bytes());
            format!("{subj} (Serial: {ser}; ID: {})", hex::encode(&cert_id))
        } else {
            format!("Certificate (ID: {})", hex::encode(&cert_id))
        };
        certs.push(TokenCertificate {
            display_name,
            cert_id,
            der_bytes,
        });
    }

    let _ = session.logout();
    Ok(certs)
}

// ============================================================================
// Signature Box Geometry Helpers (matching V1.5)
// ============================================================================

/// Natural size (100 %) of the signature image: pixels are mapped 1:1 to PDF points.
pub fn natural_signature_size_pt(image_path: &Path) -> Result<(f32, f32)> {
    let bytes = fs::read(image_path)
        .with_context(|| format!("Không thể đọc ảnh chữ ký: {}", image_path.display()))?;
    let img = image::load_from_memory(&bytes).context("Ảnh chữ ký không hợp lệ.")?;
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        bail!("Kích thước ảnh chữ ký không hợp lệ.");
    }
    Ok((w as f32, h as f32))
}

/// Find signature placement rectangles above text markers on pages (KySoPDF / V1.5 style).
/// `image_size_pt` is the signature image's own (100 %) size: the image is placed above the
/// marker text, centred on it, and never stretched.
pub fn find_text_signature_locations(
    pdf_bytes: &[u8],
    search_text: &str,
    mode: TextMatchMode,
    image_size_pt: (f32, f32),
) -> Result<Vec<(usize, PdfRect)>> {
    let query = search_text.trim();
    if query.is_empty() {
        bail!("Vui lòng nhập văn bản để tìm vị trí ký.");
    }
    let pages = pdf_engine::get_page_infos(pdf_bytes)?;
    let hits = pdf_engine::find_text_rects_on_pages(pdf_bytes, query)?;
    let mut locations = Vec::new();
    for (pno, marker) in hits {
        let Some(pinfo) = pages.get(pno) else {
            continue;
        };
        let (mut width, mut height) = image_size_pt;
        if !(width.is_finite() && height.is_finite()) || width <= 0.0 || height <= 0.0 {
            width = 150.0;
            height = 100.0;
        }
        // Never exceed the page while keeping the image ratio.
        let shrink = (pinfo.width_pt / width)
            .min(pinfo.height_pt / height)
            .min(1.0);
        width *= shrink;
        height *= shrink;
        let cx = (marker.x0 + marker.x1) * 0.5;
        let x0 = (cx - width * 0.5).clamp(0.0, (pinfo.width_pt - width).max(0.0));
        // Sit directly on top of the marker text.
        let y1 = marker.y0.clamp(height, pinfo.height_pt);
        let y0 = (y1 - height).max(0.0);
        locations.push((pno, PdfRect::new(x0, y0, x0 + width, y0 + height)));
    }
    Ok(match mode {
        TextMatchMode::First => locations.into_iter().take(1).collect(),
        TextMatchMode::Last => locations.into_iter().last().into_iter().collect(),
        TextMatchMode::All => locations,
    })
}

// ============================================================================
// Pure-Rust Incremental PDF Visual Signature + CMS SignedData via PKCS#11
// ============================================================================

const SIG_CONTENTS_HEX_LEN: usize = 16384; // 8 KiB reserved for DER CMS SignedData

fn oid(s: &str) -> Result<ObjectIdentifier> {
    s.parse::<ObjectIdentifier>()
        .map_err(|e| anyhow!("Invalid OID {s}: {e}"))
}

fn build_cms_signed_data(
    byte_range_sha256: &[u8],
    signer_cert_der: &[u8],
    sign_fn: &dyn Fn(&[u8]) -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    let cert = Certificate::from_der(signer_cert_der)
        .map_err(|e| anyhow!("Chứng thư X.509 không hợp lệ: {e}"))?;

    let sha256_oid = oid("2.16.840.1.101.3.4.2.1")?;
    let rsa_enc_oid = oid("1.2.840.113549.1.1.1")?;
    let id_data_oid = oid("1.2.840.113549.1.7.1")?;
    let id_signed_data_oid = oid("1.2.840.113549.1.7.2")?;
    let id_content_type = oid("1.2.840.113549.1.9.3")?;
    let id_message_digest = oid("1.2.840.113549.1.9.4")?;
    let id_signing_time = oid("1.2.840.113549.1.9.5")?;

    let null_any = Any::new(Tag::Null, Vec::<u8>::new())
        .map_err(|e| anyhow!("DER Null error: {e}"))?;
    let digest_alg = AlgorithmIdentifierOwned {
        oid: sha256_oid,
        parameters: Some(null_any.clone()),
    };
    let sig_alg = AlgorithmIdentifierOwned {
        oid: rsa_enc_oid,
        parameters: Some(null_any),
    };

    // Build SignedAttributes (contentType, signingTime, messageDigest)
    let ct_any = Any::from_der(&id_data_oid.to_der()?)?;
    let mut ct_vals = SetOfVec::new();
    ct_vals.insert(ct_any)?;
    let attr_ct = CmsAttribute {
        oid: id_content_type,
        values: ct_vals,
    };

    let md_oct = OctetString::new(byte_range_sha256.to_vec())?;
    let md_any = Any::from_der(&md_oct.to_der()?)?;
    let mut md_vals = SetOfVec::new();
    md_vals.insert(md_any)?;
    let attr_md = CmsAttribute {
        oid: id_message_digest,
        values: md_vals,
    };

    let now_st = std::time::SystemTime::now();
    let utctime = UtcTime::from_system_time(now_st)
        .map_err(|e| anyhow!("UtcTime error: {e}"))?;
    let st_any = Any::from_der(&utctime.to_der()?)?;
    let mut st_vals = SetOfVec::new();
    st_vals.insert(st_any)?;
    let attr_st = CmsAttribute {
        oid: id_signing_time,
        values: st_vals,
    };

    let mut signed_attrs: SetOfVec<CmsAttribute> = SetOfVec::new();
    signed_attrs.insert(attr_ct)?;
    signed_attrs.insert(attr_md)?;
    signed_attrs.insert(attr_st)?;

    // RFC 5652 §5.4: DER-encode SignedAttributes as an EXPLICIT SET (tag 0x31) for signing
    let attrs_der = signed_attrs.to_der()?;
    let signature_bytes = sign_fn(&attrs_der)?;

    let sid = SignerIdentifier::IssuerAndSerialNumber(cms::cert::IssuerAndSerialNumber {
        issuer: cert.tbs_certificate.issuer.clone(),
        serial_number: cert.tbs_certificate.serial_number.clone(),
    });

    let signer_info = SignerInfo {
        version: CmsVersion::V1,
        sid,
        digest_alg: digest_alg.clone(),
        signed_attrs: Some(signed_attrs),
        signature_algorithm: sig_alg,
        signature: OctetString::new(signature_bytes)?,
        unsigned_attrs: None,
    };

    let mut digest_algs = SetOfVec::new();
    digest_algs.insert(digest_alg)?;

    let mut cert_set = SetOfVec::new();
    cert_set.insert(CertificateChoices::Certificate(cert))?;

    let mut signer_infos = SetOfVec::new();
    signer_infos.insert(signer_info)?;

    let signed_data = SignedData {
        version: CmsVersion::V1,
        digest_algorithms: digest_algs,
        encap_content_info: EncapsulatedContentInfo {
            econtent_type: id_data_oid,
            econtent: None,
        },
        certificates: Some(CertificateSet(cert_set)),
        crls: None,
        signer_infos: cms::signed_data::SignerInfos(signer_infos),
    };

    let sd_der = signed_data.to_der()?;
    let ci = ContentInfo {
        content_type: id_signed_data_oid,
        content: Any::from_der(&sd_der)?,
    };
    Ok(ci.to_der()?)
}

/// Apply one or more visible PKCS#11 digital signatures to `pdf_bytes`.
#[allow(clippy::too_many_arguments)]
pub fn sign_pdf_bytes(
    pdf_bytes: &[u8],
    signature_image_path: &Path,
    locations: &[(usize, PdfRect)],
    lib_path: &str,
    user_pin: &str,
    cert_id: &[u8],
    token_info: Option<&TokenInfo>,
    reason: &str,
    location_text: &str,
) -> Result<Vec<u8>> {
    if locations.is_empty() {
        bail!("Không có vị trí chữ ký hợp lệ để ký.");
    }
    let img_bytes = fs::read(signature_image_path)
        .with_context(|| format!("Không thể đọc ảnh chữ ký: {}", signature_image_path.display()))?;

    // Open PKCS#11 session & locate certificate + matching private key
    let ctx = init_pkcs11(lib_path)?;
    let slot = find_matching_slot(&ctx, token_info)?;
    let session = ctx
        .open_ro_session(slot)
        .map_err(|e| anyhow!("Không thể mở phiên USB Token: {e}"))?;
    let pin = AuthPin::new(user_pin.to_owned());
    session
        .login(UserType::User, Some(&pin))
        .map_err(|e| anyhow!("Mã PIN USB Token không chính xác: {e}"))?;

    let cert_handles = session
        .find_objects(&[
            Attribute::Class(ObjectClass::CERTIFICATE),
            Attribute::Id(cert_id.to_vec()),
        ])
        .map_err(|e| anyhow!("Không tìm thấy chứng thư trên token: {e}"))?;
    let cert_handle = cert_handles
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("Không tìm thấy chứng thư có ID đã chọn trên USB Token."))?;
    let cert_der = session
        .get_attributes(cert_handle, &[AttributeType::Value])?
        .into_iter()
        .find_map(|a| match a {
            Attribute::Value(v) => Some(v),
            _ => None,
        })
        .ok_or_else(|| anyhow!("Không thể đọc nội dung DER của chứng thư."))?;

    let key_handles = session
        .find_objects(&[
            Attribute::Class(ObjectClass::PRIVATE_KEY),
            Attribute::Id(cert_id.to_vec()),
        ])
        .map_err(|e| anyhow!("Không tìm thấy khóa bí mật trên token: {e}"))?;
    let key_handle = key_handles
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("Không tìm thấy khóa ký (Private Key) tương ứng trên USB Token."))?;

    let sign_closure = |data: &[u8]| -> Result<Vec<u8>> {
        session
            .sign(&Mechanism::Sha256RsaPkcs, key_handle, data)
            .map_err(|e| anyhow!("USB Token ký thất bại (CKM_SHA256_RSA_PKCS): {e}"))
    };

    // Locations already carry the image's own (100 %) size and ratio, so they are used as-is:
    // the image is never stretched to a drawn box.
    let mut current_pdf = pdf_bytes.to_vec();
    for &(page_index, ui_rect) in locations {
        current_pdf = sign_single_pass(
            &current_pdf,
            page_index,
            ui_rect,
            &img_bytes,
            &cert_der,
            reason,
            location_text,
            &sign_closure,
        )?;
    }

    let _ = session.logout();
    Ok(current_pdf)
}

#[allow(clippy::too_many_arguments)]
fn sign_single_pass(
    pdf_bytes: &[u8],
    page_index: usize,
    ui_rect: PdfRect,
    img_bytes: &[u8],
    cert_der: &[u8],
    reason: &str,
    location_text: &str,
    sign_fn: &dyn Fn(&[u8]) -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    let mut doc = crate::pdf_engine::load_lopdf_resilient(pdf_bytes).context("PDF đầu vào không hợp lệ")?;
    let pages = doc.get_pages();
    let page_num = (page_index + 1) as u32;
    let page_id = *pages
        .get(&page_num)
        .ok_or_else(|| anyhow!("Trang {} không tồn tại trong PDF.", page_index + 1))?;

    let pdf_rect = ui_rect_to_pdf_rect(&doc, page_id, ui_rect);
    let (_, rot) = lopdf_page_box_and_rotation(&doc, page_id);
    let box_w = (pdf_rect[2] - pdf_rect[0]).max(1.0);
    let box_h = (pdf_rect[3] - pdf_rect[1]).max(1.0);

    // Embed signature image & build visual appearance stream
    let img_xobj_id = embed_image_xobject(&mut doc, img_bytes)?;
    let ap_cmd = if rot == 90 {
        format!("q 0 {box_h:.2} -{box_w:.2} 0 {box_w:.2} 0 cm /ImSig Do Q\n")
    } else if rot == 270 {
        format!("q 0 -{box_h:.2} {box_w:.2} 0 0 {box_h:.2} cm /ImSig Do Q\n")
    } else {
        format!("q {box_w:.2} 0 0 {box_h:.2} 0 0 cm /ImSig Do Q\n")
    };
    let ap_stream_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "FormType" => 1_i64,
            "BBox" => vec![0.into(), 0.into(), box_w.into(), box_h.into()],
            "Resources" => dictionary! {
                "XObject" => dictionary! { "ImSig" => img_xobj_id },
            },
        },
        ap_cmd.into_bytes(),
    ));

    let field_name = format!(
        "Signature_p{}_{}",
        page_index + 1,
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let now_pdf = Utc::now().format("D:%Y%m%d%H%M%SZ").to_string();

    // Unique marker strings so we can locate /ByteRange and /Contents deterministically
    let br_placeholder = b"__TRON_BYTERANGE_PLACEHOLDER_00000000000000000000__";
    let zero_contents = vec![0u8; SIG_CONTENTS_HEX_LEN / 2];

    let mut sig_dict = dictionary! {
        "Type" => "Sig",
        "Filter" => "Adobe.PPKLite",
        "SubFilter" => "adbe.pkcs7.detached",
        "M" => Object::string_literal(now_pdf),
        "ByteRange" => Object::Name(br_placeholder.to_vec()),
        "Contents" => Object::String(zero_contents, lopdf::StringFormat::Hexadecimal),
    };
    if !reason.trim().is_empty() {
        sig_dict.set("Reason", pdf_engine::encode_pdf_utf16_string(reason));
    }
    if !location_text.trim().is_empty() {
        sig_dict.set("Location", pdf_engine::encode_pdf_utf16_string(location_text));
    }
    let sig_v_id = doc.add_object(sig_dict);

    let widget_id = doc.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "Widget",
        "FT" => "Sig",
        "T" => Object::string_literal(field_name),
        "V" => sig_v_id,
        "P" => page_id,
        "Rect" => vec![pdf_rect[0].into(), pdf_rect[1].into(), pdf_rect[2].into(), pdf_rect[3].into()],
        "F" => 132_i64, // Print | Locked
        "AP" => dictionary! { "N" => ap_stream_id },
    });

    // Attach widget to page /Annots
    let mut annots: Vec<Object> = doc
        .get_dictionary(page_id)
        .ok()
        .and_then(|d| d.get(b"Annots").ok())
        .and_then(|o| doc.dereference(o).ok())
        .and_then(|(_, o)| o.as_array().ok())
        .cloned()
        .unwrap_or_default();
    annots.push(Object::Reference(widget_id));
    if let Ok(pd) = doc.get_object_mut(page_id).and_then(Object::as_dict_mut) {
        pd.set("Annots", Object::Array(annots));
    }

    // Attach widget to Catalog /AcroForm /Fields & set /SigFlags 3
    let catalog_id = doc.trailer.get(b"Root")?.as_reference()?;
    let mut fields_arr: Vec<Object> = doc
        .get_dictionary(catalog_id)
        .ok()
        .and_then(|c| c.get(b"AcroForm").ok())
        .and_then(|o| doc.dereference(o).ok())
        .and_then(|(_, o)| o.as_dict().ok())
        .and_then(|af| af.get(b"Fields").ok())
        .and_then(|o| doc.dereference(o).ok())
        .and_then(|(_, o)| o.as_array().ok())
        .cloned()
        .unwrap_or_default();
    fields_arr.push(Object::Reference(widget_id));
    let acro_id = doc.add_object(dictionary! {
        "Fields" => Object::Array(fields_arr),
        "SigFlags" => 3_i64,
    });
    if let Ok(cat) = doc.get_object_mut(catalog_id).and_then(Object::as_dict_mut) {
        cat.set("AcroForm", acro_id);
    }

    // Serialize PDF without compressing the /Sig dictionary
    let mut out_buf = Vec::new();
    doc.save_to(&mut out_buf)?;

    // Locate `/ByteRange /__TRON_BYTERANGE_...` and `/Contents <0000...>`
    let needle_br = [b"/".as_slice(), br_placeholder.as_slice()].concat();
    let br_pos = find_subsequence(&out_buf, &needle_br)
        .ok_or_else(|| anyhow!("Không tìm thấy vùng ByteRange placeholder trong PDF."))?;

    let zeros_hex = vec![b'0'; SIG_CONTENTS_HEX_LEN];
    let needle_contents = [b"<".as_slice(), zeros_hex.as_slice(), b">".as_slice()].concat();
    let contents_pos = find_subsequence(&out_buf, &needle_contents)
        .ok_or_else(|| anyhow!("Không tìm thấy vùng Contents placeholder trong PDF."))?;

    let o1 = 0usize;
    let l1 = contents_pos;
    let o2 = contents_pos + needle_contents.len();
    let l2 = out_buf.len() - o2;

    let br_formatted = format!("[{o1} {l1} {o2} {l2}]");
    if br_formatted.len() > needle_br.len() {
        bail!("ByteRange vượt kích thước vùng đệm.");
    }
    // Patch ByteRange in place with trailing spaces (preserves all byte offsets!)
    out_buf[br_pos..br_pos + br_formatted.len()].copy_from_slice(br_formatted.as_bytes());
    for b in &mut out_buf[br_pos + br_formatted.len()..br_pos + needle_br.len()] {
        *b = b' ';
    }

    // Compute SHA-256 over the exact ByteRange slices
    let mut hasher = Sha256::new();
    hasher.update(&out_buf[o1..o1 + l1]);
    hasher.update(&out_buf[o2..o2 + l2]);
    let digest = hasher.finalize();

    // Create CMS SignedData signed by the hardware USB Token
    let cms_der = build_cms_signed_data(&digest, cert_der, sign_fn)?;
    let cms_hex = hex::encode_upper(&cms_der);
    if cms_hex.len() > SIG_CONTENTS_HEX_LEN {
        bail!(
            "Chữ ký CMS ({} bytes) vượt quá bộ đệm dự phòng ({} bytes).",
            cms_der.len(),
            SIG_CONTENTS_HEX_LEN / 2
        );
    }

    // Write CMS hex inside `<...>` leaving remaining zeros intact
    let hex_start = contents_pos + 1;
    out_buf[hex_start..hex_start + cms_hex.len()].copy_from_slice(cms_hex.as_bytes());

    Ok(out_buf)
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Helper to compress data (used in tests/utilities).
#[allow(dead_code)]
fn _flate_bytes(input: &[u8]) -> Result<Vec<u8>> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(input)?;
    Ok(enc.finish()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_matching_parity() {
        assert_eq!(match_provider("vnptca_p11_v8.dll"), Some("VNPT"));
        assert_eq!(match_provider("viettel-ca_v6.dll"), Some("Viettel"));
        assert_eq!(match_provider("bkavca_p11.dll"), Some("BKAV"));
        assert_eq!(
            match_provider("bit4xpki.dll"),
            Some("Ban Cơ yếu Chính phủ (Bit4id)")
        );
        assert_eq!(match_provider("libbit4xpki.so"), Some("Ban Cơ yếu Chính phủ (Bit4id)"));
        assert_eq!(match_provider("kernel32.dll"), None);
    }

}
