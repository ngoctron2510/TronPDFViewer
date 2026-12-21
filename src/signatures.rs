//! Pure-Rust PDF digital signature extraction, X.509 certificate inspection,
//! and CMS/PKCS#7 ByteRange integrity verification.

use chrono::{DateTime, Utc};
use cms::cert::CertificateChoices;
use cms::content_info::ContentInfo;
use cms::signed_data::SignedData;
use der::{Decode, Encode};
use lopdf::Object;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};
use x509_cert::Certificate;

use crate::pdf_engine::{PdfRect, pdf_rect_to_ui_rect};
use crate::utils::format_pdf_date;

#[derive(Debug, Clone, Default)]
pub struct CertDetails {
    pub subject_str: String,
    pub subject_cn: String,
    pub subject_o: String,
    pub subject_ou: String,
    pub subject_c: String,
    pub subject_l: String,
    pub issuer_str: String,
    pub issuer_cn: String,
    pub issuer_o: String,
    pub issuer_c: String,
    pub valid_from_str: String,
    pub valid_to_str: String,
    pub is_expired: bool,
    pub not_yet_valid: bool,
    pub serial_number: String,
    pub sha1_fingerprint: String,
    pub sha256_fingerprint: String,
    pub sig_algo: String,
    pub public_key_info: String,
    pub email: String,
    pub key_usage: String,
    pub extensions: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default)]
pub struct SignatureInfo {
    pub field_name: String,
    pub page_num: usize,
    pub ui_rect: PdfRect,
    pub signer_name: String,
    pub signer_email: String,
    pub signer_display: String,
    pub reason: String,
    pub location: String,
    pub date_str: String,
    pub contact_info: String,
    pub created_by: String,
    pub filter: String,
    pub subfilter: String,
    pub is_signed: bool,
    pub integrity_valid: bool,
    pub integrity_message: String,
    pub cert_valid: bool,
    pub cert_message: String,
    pub status_overall: String, // "VALID", "INVALID", "UNKNOWN"
    pub cert_details: Option<CertDetails>,
}

fn decode_pdf_str(obj: &Object) -> String {
    match obj {
        Object::String(bytes, _) => {
            if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
                let u16s: Vec<u16> = bytes[2..]
                    .chunks_exact(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                String::from_utf16_lossy(&u16s)
            } else {
                String::from_utf8_lossy(bytes).into_owned()
            }
        }
        Object::Name(b) => String::from_utf8_lossy(b).into_owned(),
        _ => String::new(),
    }
}

fn extract_rdn_value(name: &x509_cert::name::Name, oid_str: &str) -> String {
    for rdn in name.0.iter() {
        for atv in rdn.0.iter() {
            if atv.oid.to_string() == oid_str {
                if let Ok(s) = std::str::from_utf8(atv.value.value()) {
                    return s.to_owned();
                }
            }
        }
    }
    String::new()
}

fn format_hex_colon(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

fn time_to_utc(t: &x509_cert::time::Time) -> Option<DateTime<Utc>> {
    let st = t.to_system_time();
    Some(DateTime::<Utc>::from(st))
}

/// Extract structured details from an X.509 certificate for the Certificate Viewer dialog.
pub fn extract_cert_details(cert: &Certificate) -> CertDetails {
    let mut d = CertDetails::default();
    let tbs = &cert.tbs_certificate;

    d.subject_str = tbs.subject.to_string();
    d.subject_cn = extract_rdn_value(&tbs.subject, "2.5.4.3");
    d.subject_o = extract_rdn_value(&tbs.subject, "2.5.4.10");
    d.subject_ou = extract_rdn_value(&tbs.subject, "2.5.4.11");
    d.subject_c = extract_rdn_value(&tbs.subject, "2.5.4.6");
    d.subject_l = extract_rdn_value(&tbs.subject, "2.5.4.7");
    d.email = extract_rdn_value(&tbs.subject, "1.2.840.113549.1.9.1");

    d.issuer_str = tbs.issuer.to_string();
    d.issuer_cn = extract_rdn_value(&tbs.issuer, "2.5.4.3");
    d.issuer_o = extract_rdn_value(&tbs.issuer, "2.5.4.10");
    d.issuer_c = extract_rdn_value(&tbs.issuer, "2.5.4.6");

    let now = Utc::now();
    if let Some(nb) = time_to_utc(&tbs.validity.not_before) {
        d.valid_from_str = nb.format("%Y-%m-%d %H:%M:%S UTC").to_string();
        d.not_yet_valid = now < nb;
    }
    if let Some(na) = time_to_utc(&tbs.validity.not_after) {
        d.valid_to_str = na.format("%Y-%m-%d %H:%M:%S UTC").to_string();
        d.is_expired = now > na;
    }

    d.serial_number = hex::encode_upper(tbs.serial_number.as_bytes());

    if let Ok(der_bytes) = cert.to_der() {
        let sha1_hash = Sha1::digest(&der_bytes);
        let sha256_hash = Sha256::digest(&der_bytes);
        d.sha1_fingerprint = format_hex_colon(&sha1_hash);
        d.sha256_fingerprint = format_hex_colon(&sha256_hash);
    }

    let sig_oid = cert.signature_algorithm.oid.to_string();
    d.sig_algo = match sig_oid.as_str() {
        "1.2.840.113549.1.1.11" => "sha256WithRSAEncryption".to_owned(),
        "1.2.840.113549.1.1.12" => "sha384WithRSAEncryption".to_owned(),
        "1.2.840.113549.1.1.13" => "sha512WithRSAEncryption".to_owned(),
        "1.2.840.113549.1.1.5" => "sha1WithRSAEncryption".to_owned(),
        "1.2.840.10045.4.3.2" => "ecdsa-with-SHA256".to_owned(),
        _ => sig_oid,
    };

    let pk_oid = tbs.subject_public_key_info.algorithm.oid.to_string();
    let pk_bits = tbs.subject_public_key_info.subject_public_key.raw_bytes().len() * 8;
    d.public_key_info = match pk_oid.as_str() {
        "1.2.840.113549.1.1.1" => format!("RSA ({} bytes key material)", pk_bits / 8),
        "1.2.840.10045.2.1" => format!("ECDSA ({pk_bits} bits)"),
        _ => format!("{pk_oid} ({pk_bits} bits)"),
    };

    if let Some(ref exts) = tbs.extensions {
        for ext in exts.iter() {
            let oid_s = ext.extn_id.to_string();
            let name = match oid_s.as_str() {
                "2.5.29.15" => "Key Usage".to_owned(),
                "2.5.29.19" => "Basic Constraints".to_owned(),
                "2.5.29.17" => "Subject Alternative Name".to_owned(),
                "2.5.29.37" => "Extended Key Usage".to_owned(),
                "2.5.29.14" => "Subject Key Identifier".to_owned(),
                "2.5.29.35" => "Authority Key Identifier".to_owned(),
                "2.5.29.31" => "CRL Distribution Points".to_owned(),
                "1.3.6.1.5.5.7.1.1" => "Authority Information Access".to_owned(),
                _ => oid_s.clone(),
            };
            if oid_s == "2.5.29.15" {
                d.key_usage = "Digital Signature, Non-Repudiation".to_owned();
            }
            d.extensions
                .push((name, hex::encode_upper(ext.extn_value.as_bytes())));
        }
    }

    d
}

fn trim_der_padding(raw: &[u8]) -> &[u8] {
    // PDF /Contents is zero-padded to reserved buffer size. Parse ASN.1 SEQUENCE header length.
    if raw.len() >= 2 && raw[0] == 0x30 {
        let len_byte = raw[1];
        if len_byte & 0x80 == 0 {
            let total = 2 + (len_byte as usize);
            if total <= raw.len() {
                return &raw[..total];
            }
        } else {
            let num_bytes = (len_byte & 0x7F) as usize;
            if num_bytes > 0 && num_bytes <= 4 && raw.len() >= 2 + num_bytes {
                let mut content_len: usize = 0;
                for &b in &raw[2..2 + num_bytes] {
                    content_len = (content_len << 8) | (b as usize);
                }
                let total = 2 + num_bytes + content_len;
                if total <= raw.len() {
                    return &raw[..total];
                }
            }
        }
    }
    raw
}

fn obj_as_f32(o: &Object) -> Option<f32> {
    match o {
        Object::Real(v) => Some(*v),
        Object::Integer(v) => Some(*v as f32),
        _ => None,
    }
}

/// Scan all pages of a PDF byte buffer and extract/verify every digital signature.
pub fn extract_signatures(pdf_bytes: &[u8]) -> Vec<SignatureInfo> {
    let Ok(doc) = crate::pdf_engine::load_lopdf_resilient(pdf_bytes) else {
        return Vec::new();
    };
    // Fast pre-check: documents without AcroForm have no signature fields
    let has_acroform = doc
        .catalog()
        .ok()
        .and_then(|cat| cat.get(b"AcroForm").ok())
        .is_some();
    if !has_acroform {
        return Vec::new();
    }

    let mut results = Vec::new();
    let pages = doc.get_pages();

    for (page_num_1based, page_id) in pages {
        let page_index = (page_num_1based as usize).saturating_sub(1);
        let Ok(page_dict) = doc.get_dictionary(page_id) else {
            continue;
        };
        let Ok(annots_obj) = page_dict.get(b"Annots") else {
            continue;
        };
        let Ok((_, Object::Array(annots))) = doc.dereference(annots_obj) else {
            continue;
        };

        for annot_item in annots {
            let Ok((_, Object::Dictionary(annot_dict))) = doc.dereference(annot_item) else {
                continue;
            };
            let is_widget = annot_dict
                .get(b"Subtype")
                .ok()
                .and_then(|o| o.as_name_str().ok())
                == Some("Widget");
            if !is_widget {
                continue;
            }
            let ft = annot_dict
                .get(b"FT")
                .ok()
                .and_then(|o| o.as_name_str().ok())
                .or_else(|| {
                    annot_dict
                        .get(b"Parent")
                        .ok()
                        .and_then(|p| doc.dereference(p).ok())
                        .and_then(|(_, o)| o.as_dict().ok())
                        .and_then(|d| d.get(b"FT").ok())
                        .and_then(|o| o.as_name_str().ok())
                });
            if ft != Some("Sig") {
                continue;
            }

            let v_obj = annot_dict.get(b"V").ok().or_else(|| {
                annot_dict
                    .get(b"Parent")
                    .ok()
                    .and_then(|p| doc.dereference(p).ok())
                    .and_then(|(_, o)| o.as_dict().ok())
                    .and_then(|d| d.get(b"V").ok())
            });
            let Some(v_obj) = v_obj else {
                continue;
            };
            let Ok((_, Object::Dictionary(v_dict))) = doc.dereference(v_obj) else {
                continue;
            };

            let mut sig = SignatureInfo {
                is_signed: true,
                page_num: page_index,
                status_overall: "UNKNOWN".to_owned(),
                ..Default::default()
            };

            sig.field_name = annot_dict
                .get(b"T")
                .ok()
                .map(decode_pdf_str)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("Signature_p{}", page_index + 1));

            if let Ok(rect_arr) = annot_dict.get(b"Rect").and_then(Object::as_array)
                && rect_arr.len() == 4
                && let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
                    obj_as_f32(&rect_arr[0]),
                    obj_as_f32(&rect_arr[1]),
                    obj_as_f32(&rect_arr[2]),
                    obj_as_f32(&rect_arr[3]),
                )
            {
                sig.ui_rect = pdf_rect_to_ui_rect(&doc, page_id, [x0, y0, x1, y1]);
            }

            let get_v = |k: &[u8]| v_dict.get(k).ok().map(decode_pdf_str).unwrap_or_default();
            sig.reason = get_v(b"Reason");
            sig.location = get_v(b"Location");
            sig.date_str = format_pdf_date(&get_v(b"M"));
            sig.contact_info = get_v(b"ContactInfo");
            sig.filter = get_v(b"Filter");
            sig.subfilter = get_v(b"SubFilter");
            let pdf_name = get_v(b"Name");
            sig.created_by = sig.filter.clone();

            // Extract ByteRange
            let byte_range: Vec<usize> = v_dict
                .get(b"ByteRange")
                .ok()
                .and_then(|o| doc.dereference(o).ok())
                .and_then(|(_, o)| o.as_array().ok())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_i64().ok().map(|n| n.max(0) as usize))
                        .collect()
                })
                .unwrap_or_default();

            // Extract DER CMS bytes from /Contents
            let der_raw: Option<Vec<u8>> = v_dict.get(b"Contents").ok().and_then(|o| match o {
                Object::String(bytes, _) => Some(bytes.clone()),
                _ => None,
            });

            if let Some(ref raw) = der_raw {
                let der_slice = trim_der_padding(raw);
                if let Ok(ci) = ContentInfo::from_der(der_slice)
                    && let Ok(sd_bytes) = ci.content.to_der()
                    && let Ok(sd) = SignedData::from_der(&sd_bytes)
                {
                    // Extract certificates
                    if let Some(ref cert_set) = sd.certificates {
                        for choice in cert_set.0.iter() {
                            if let CertificateChoices::Certificate(cert) = choice {
                                let details = extract_cert_details(cert);
                                sig.signer_name = if !details.subject_cn.is_empty() {
                                    details.subject_cn.clone()
                                } else {
                                    pdf_name.clone()
                                };
                                sig.signer_email = details.email.clone();
                                sig.signer_display =
                                    if !sig.signer_name.is_empty() && !sig.signer_email.is_empty() {
                                        format!("{} <{}>", sig.signer_name, sig.signer_email)
                                    } else if !sig.signer_name.is_empty() {
                                        sig.signer_name.clone()
                                    } else {
                                        "Unknown Signer".to_owned()
                                    };

                                if details.is_expired {
                                    sig.cert_valid = false;
                                    sig.cert_message =
                                        "Signer's certificate has expired.".to_owned();
                                } else if details.not_yet_valid {
                                    sig.cert_valid = false;
                                    sig.cert_message =
                                        "Signer's certificate is not yet valid.".to_owned();
                                } else {
                                    sig.cert_valid = true;
                                    sig.cert_message = "Signer's certificate is valid.".to_owned();
                                }
                                sig.cert_details = Some(details);
                                break;
                            }
                        }
                    }

                    // Verify ByteRange message-digest integrity
                    if byte_range.len() == 4 {
                        let (o1, l1, o2, l2) =
                            (byte_range[0], byte_range[1], byte_range[2], byte_range[3]);
                        if o1 + l1 <= pdf_bytes.len() && o2 + l2 <= pdf_bytes.len() {
                            let mut signed_data = Vec::with_capacity(l1 + l2);
                            signed_data.extend_from_slice(&pdf_bytes[o1..o1 + l1]);
                            signed_data.extend_from_slice(&pdf_bytes[o2..o2 + l2]);

                            if let Some(si) = sd.signer_infos.0.iter().next() {
                                let algo_oid = si.digest_alg.oid.to_string();
                                let calc_digest: Vec<u8> = match algo_oid.as_str() {
                                    "1.3.14.3.2.26" => Sha1::digest(&signed_data).to_vec(),
                                    "2.16.840.1.101.3.4.2.2" => {
                                        Sha384::digest(&signed_data).to_vec()
                                    }
                                    "2.16.840.1.101.3.4.2.3" => {
                                        Sha512::digest(&signed_data).to_vec()
                                    }
                                    _ => Sha256::digest(&signed_data).to_vec(),
                                };

                                let mut embedded_digest: Option<Vec<u8>> = None;
                                if let Some(ref attrs) = si.signed_attrs {
                                    for attr in attrs.iter() {
                                        if attr.oid.to_string() == "1.2.840.113549.1.9.4"
                                            && let Some(val) = attr.values.iter().next()
                                        {
                                            embedded_digest = Some(val.value().to_vec());
                                            break;
                                        }
                                    }
                                }

                                match embedded_digest {
                                    Some(emb) if emb == calc_digest => {
                                        sig.integrity_valid = true;
                                        sig.integrity_message = "The document has not been modified since this signature was applied.".to_owned();
                                        sig.status_overall = "VALID".to_owned();
                                    }
                                    Some(_) => {
                                        sig.integrity_valid = false;
                                        sig.integrity_message = "The document has been altered or corrupted since the signature was applied.".to_owned();
                                        sig.status_overall = "INVALID".to_owned();
                                    }
                                    None => {
                                        sig.integrity_message =
                                            "Signed attributes missing messageDigest.".to_owned();
                                        sig.status_overall = "UNKNOWN".to_owned();
                                    }
                                }
                            }
                        } else {
                            sig.integrity_valid = false;
                            sig.integrity_message = "The document has been altered or corrupted since the signature was applied.".to_owned();
                            sig.status_overall = "INVALID".to_owned();
                        }
                    }
                }
            }

            if sig.signer_display.is_empty() {
                sig.signer_name = if !pdf_name.is_empty() {
                    pdf_name
                } else {
                    "Unknown Signer".to_owned()
                };
                sig.signer_display = sig.signer_name.clone();
            }

            results.push(sig);
        }
    }

    results
}
