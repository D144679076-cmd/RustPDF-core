//! Integration tests for the digital signatures feature (Phase 2).
//!
//! Requires: `--features signatures`
//! Fixtures: `tests/fixtures/test_key.der`, `tests/fixtures/test_cert.der`

#[cfg(feature = "signatures")]
mod tests {
    use pdf_core::signatures::{sign_document, verify_signatures, SignatureOptions};
    use std::fs;
    use std::path::PathBuf;
    use x509_cert::der::Decode;

    fn fixture(name: &str) -> Vec<u8> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        fs::read(&path).unwrap_or_else(|e| panic!("cannot read fixture {name}: {e}"))
    }

    fn options() -> SignatureOptions {
        SignatureOptions {
            rect: [10.0, 10.0, 200.0, 50.0],
            page_index: 0,
            field_name: "Sig1".to_owned(),
            reason: Some("Test signing".to_owned()),
            location: None,
            contact_info: None,
            ltv: false,
            ltv_crls: Vec::new(),
            ltv_ocsps: Vec::new(),
            tsa_url: None,
            transport: None,
        }
    }

    /// Activate a test Enterprise license so `require()` passes.
    fn activate_test_license() {
        let key = pdf_core::license::encode_license_key(
            pdf_core::license::Tier::Enterprise,
            0,
            "Test Suite",
        );
        pdf_core::license::activate(
            pdf_core::license::validate_license_key(&key).expect("valid test key"),
        )
        .ok(); // ignore if already activated from another test
    }

    #[test]
    fn sign_and_verify_round_trip() {
        // Activate a test Enterprise license so require() passes.
        let key = pdf_core::license::encode_license_key(
            pdf_core::license::Tier::Enterprise,
            0,
            "Test Suite",
        );
        pdf_core::license::activate(
            pdf_core::license::validate_license_key(&key).expect("valid test key"),
        )
        .ok(); // ignore if already activated from another test

        let pdf = fixture("minimal.pdf");
        let private_key_der = fixture("test_key.der");
        let cert_der = fixture("test_cert.der");

        let signed = sign_document(&pdf, &private_key_der, &cert_der, &options())
            .expect("sign_document should succeed");

        assert!(
            signed.len() > pdf.len(),
            "signed PDF must be larger than the original"
        );

        let results = verify_signatures(&signed).expect("verify_signatures should succeed");
        assert_eq!(results.len(), 1, "should find exactly one signature field");

        let result = &results[0];
        assert_eq!(result.field_name, "Sig1");
        assert!(
            result.signature_valid,
            "signature must be mathematically valid; error: {:?}",
            result.error
        );
        assert!(
            result.covers_whole_file,
            "signature must cover the whole file"
        );
    }

    #[test]
    fn tampered_pdf_fails_verification() {
        let key = pdf_core::license::encode_license_key(
            pdf_core::license::Tier::Enterprise,
            0,
            "Test Suite",
        );
        pdf_core::license::activate(
            pdf_core::license::validate_license_key(&key).expect("valid test key"),
        )
        .ok();

        let pdf = fixture("minimal.pdf");
        let private_key_der = fixture("test_key.der");
        let cert_der = fixture("test_cert.der");

        let mut signed = sign_document(&pdf, &private_key_der, &cert_der, &options())
            .expect("sign_document should succeed");

        // Flip a byte in the signed region (near the beginning, which is in range 1).
        if signed.len() > 10 {
            signed[10] ^= 0xff;
        }

        let results = verify_signatures(&signed).expect("verify_signatures should not crash");
        assert_eq!(results.len(), 1);
        assert!(
            !results[0].signature_valid,
            "tampered PDF should fail verification"
        );
    }

    // ── LTV / DSS / chain / revocation (Phase 5) ─────────────────────────────

    fn ltv_options() -> SignatureOptions {
        SignatureOptions {
            rect: [10.0, 10.0, 200.0, 50.0],
            page_index: 0,
            field_name: "Sig1".to_owned(),
            reason: Some("LTV signing".to_owned()),
            location: None,
            contact_info: None,
            ltv: true,
            ltv_crls: Vec::new(),
            ltv_ocsps: Vec::new(),
            tsa_url: None,
            transport: None,
        }
    }

    #[test]
    fn ltv_sign_embeds_dss_and_verifies_with_chain() {
        activate_test_license();

        let pdf = fixture("minimal.pdf");
        let private_key_der = fixture("test_key.der");
        let cert_der = fixture("test_cert.der");

        let signed = sign_document(&pdf, &private_key_der, &cert_der, &ltv_options())
            .expect("LTV sign should succeed");

        // Verify: signature valid, DSS appended → covers_whole_file == false.
        let results = verify_signatures(&signed).expect("verify should succeed");
        assert_eq!(results.len(), 1);
        let v = &results[0];
        assert!(
            v.signature_valid,
            "LTV-signed doc must verify: {:?}",
            v.error
        );
        assert!(
            !v.covers_whole_file,
            "DSS append after the signed range → ByteRange no longer reaches EOF"
        );
        let chain = v.chain.as_ref().expect("chain outcome present");
        assert!(
            chain.chain_valid,
            "self-signed chain must verify: {:?}",
            chain.errors
        );
        assert!(chain.chain_complete, "self-signed cert completes the chain");
        assert_eq!(chain.chain_len, 1);
        // No revocation material supplied → Unknown, never a positive claim.
        assert_eq!(
            v.revocation,
            pdf_core::signatures::RevocationStatus::Unknown
        );

        // DSS structure parsed back: pools contain the signer cert, VRI key
        // matches SHA-1 of the CMS /Contents.
        use sha1::{Digest, Sha1};
        let doc = pdf_core::parser::objects::PdfDocument::parse(signed.clone())
            .expect("parse signed doc");
        let cat = doc
            .resolve(doc.trailer.get("Root").expect("Root"))
            .expect("catalog")
            .as_dict()
            .expect("catalog dict")
            .clone();
        let dss = pdf_core::signatures::parse_dss(&doc, &cat)
            .expect("DSS parse")
            .expect("DSS present after LTV sign");
        assert_eq!(dss.certs.len(), 1, "signer cert pooled");
        assert_eq!(dss.vri.len(), 1);
        // Locate the /Contents bytes: VRI key = SHA-1 hex of the CMS DER.
        // Extract from the doc by re-verifying: find the sig dict contents.
        let contents = find_sig_contents(&doc);
        let expected_key: String = Sha1::digest(&contents)
            .iter()
            .map(|b| format!("{:02X}", b))
            .collect();
        assert_eq!(
            dss.vri[0].signature_hash_hex.to_uppercase(),
            expected_key,
            "VRI key must be SHA-1 of /Contents"
        );
        // Pooled cert bytes equal the signer cert fixture.
        let pooled = dss.certs[0].der(&doc).expect("pool cert DER");
        assert_eq!(pooled, cert_der);
    }

    /// Extract the raw `/Contents` string bytes of the first /Sig /V dict.
    fn find_sig_contents(doc: &pdf_core::parser::objects::PdfDocument) -> Vec<u8> {
        use pdf_core::parser::objects::PdfObject;
        let cat = doc
            .resolve(doc.trailer.get("Root").expect("Root"))
            .expect("catalog");
        let acro = cat
            .as_dict()
            .and_then(|d| d.get("AcroForm").cloned())
            .expect("AcroForm");
        let acro_dict = doc
            .resolve(&acro)
            .expect("acroform")
            .as_dict()
            .expect("acroform dict")
            .clone();
        let fields = match acro_dict.get("Fields") {
            Some(PdfObject::Array(a)) => a.clone(),
            _ => panic!("no fields"),
        };
        for f in &fields {
            let field = doc
                .resolve(f)
                .expect("field")
                .as_dict()
                .cloned()
                .expect("field dict");
            if let Some(PdfObject::Reference(id, _)) = field.get("V") {
                let sig = doc.get_object(*id).expect("sig dict");
                if let Some(d) = sig.as_dict() {
                    if let Some(PdfObject::String(b)) = d.get("Contents") {
                        let end = b.iter().rposition(|&x| x != 0).map(|p| p + 1).unwrap_or(0);
                        return b[..end].to_vec();
                    }
                }
            }
        }
        panic!("no /Contents found");
    }

    // ── Revocation: CRL + OCSP hand-built fixtures signed with the test key ──

    /// Load the RSA test key (PKCS#8 DER) as an `RsaPrivateKey`.
    fn test_rsa_key() -> rsa::RsaPrivateKey {
        use rsa::pkcs8::DecodePrivateKey;
        let der = fixture("test_key.der");
        rsa::RsaPrivateKey::from_pkcs8_der(&der).expect("test key parses")
    }

    /// Name DER for "CN=<cn>": SEQ( SET( SEQ(OID 2.5.4.3, PrintableString) ) ).
    fn name_der(cn: &str) -> Vec<u8> {
        let cn_oid = der_oid(&[0x55, 0x04, 0x03]); // 2.5.4.3
        let value = der_tlv(0x13, cn.as_bytes()); // PrintableString
        let atv = der_seq(&[cn_oid, value].concat());
        let rdn = der_tlv(0x31, &atv); // SET OF AttributeTypeAndValue
        der_seq(&rdn) // Name = SEQUENCE OF RDN
    }

    fn sha256_alg_id() -> Vec<u8> {
        let mut v = der_oid(&[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01]);
        v.extend(der_null());
        der_seq(&v)
    }

    /// AlgorithmIdentifier for sha256WithRSAEncryption (1.2.840.113549.1.1.11)
    /// — the *signature* algorithm; the bare SHA-256 digest OID does not match
    /// the verifier's signature-OID table.
    fn rsa_sha256_alg_id() -> Vec<u8> {
        let mut v = der_oid(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b]);
        v.extend(der_null());
        der_seq(&v)
    }

    // Minimal DER primitives (mirror of signatures::cms, which is pub(crate)):
    // integration tests cannot see the internal module, so encode locally.
    fn der_len(len: usize) -> Vec<u8> {
        if len < 128 {
            vec![len as u8]
        } else if len < 256 {
            vec![0x81, len as u8]
        } else if len < 65536 {
            vec![0x82, (len >> 8) as u8, (len & 0xff) as u8]
        } else {
            let b = (len as u32).to_be_bytes();
            let start = b.iter().position(|&x| x != 0).unwrap_or(3);
            let n = 4 - start;
            let mut v = vec![0x80 | n as u8];
            v.extend_from_slice(&b[start..]);
            v
        }
    }
    fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut v = vec![tag];
        v.extend(der_len(content.len()));
        v.extend_from_slice(content);
        v
    }
    fn der_seq(c: &[u8]) -> Vec<u8> {
        der_tlv(0x30, c)
    }
    fn der_set(c: &[u8]) -> Vec<u8> {
        der_tlv(0x31, c)
    }
    fn der_oid(bytes: &[u8]) -> Vec<u8> {
        der_tlv(0x06, bytes)
    }
    fn der_octet(data: &[u8]) -> Vec<u8> {
        der_tlv(0x04, data)
    }
    fn der_null() -> Vec<u8> {
        vec![0x05, 0x00]
    }
    fn der_int_pos(bytes: &[u8]) -> Vec<u8> {
        let start = bytes
            .iter()
            .position(|&b| b != 0)
            .unwrap_or(bytes.len().saturating_sub(1));
        let bytes = &bytes[start..];
        let mut c = Vec::new();
        if bytes.first().copied().unwrap_or(0) >= 0x80 {
            c.push(0x00);
        }
        c.extend_from_slice(bytes);
        der_tlv(0x02, &c)
    }
    fn der_int_u32(val: u32) -> Vec<u8> {
        der_int_pos(&val.to_be_bytes())
    }
    fn der_utctime(unix_ts: u64) -> Vec<u8> {
        // Mirror of cms::der_utctime formatting (2-digit year UTCTime).
        let mut s = unix_ts;
        let sec = s % 60;
        s /= 60;
        let min = s % 60;
        s /= 60;
        let hour = s % 24;
        s /= 24;
        let leap = |y: u32| (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
        let mut y = 1970u32;
        let mut d = s as u32;
        loop {
            let yd = if leap(y) { 366 } else { 365 };
            if d < yd {
                break;
            }
            d -= yd;
            y += 1;
        }
        let md = [
            31u32,
            if leap(y) { 29 } else { 28 },
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ];
        let mut mo = 1u32;
        for &m in &md {
            if d < m {
                break;
            }
            d -= m;
            mo += 1;
        }
        let t = format!(
            "{:02}{:02}{:02}{:02}{:02}{:02}Z",
            y % 100,
            mo,
            d + 1,
            hour,
            min,
            sec
        );
        der_tlv(0x17, t.as_bytes())
    }

    /// Build a v2 CRL DER: CertificateList signed by the test key.
    /// `issuer_name_der` — the issuer Name DER (must equal the signer cert's
    /// issuer, else `check_crl_for` sees an unrelated CRL).
    /// `revoked_serial` — serial listed as revoked, as exact magnitude bytes
    /// (None → empty list).
    fn build_crl(issuer_name_der: &[u8], revoked_serial: Option<&[u8]>) -> Vec<u8> {
        let key = test_rsa_key();

        let tbs = {
            let mut c = der_int_u32(1); // version v2
            c.extend(rsa_sha256_alg_id()); // signature
            c.extend(issuer_name_der); // issuer
            c.extend(der_utctime(1_000_000_000)); // thisUpdate
            c.extend(der_utctime(4_000_000_000)); // nextUpdate
            if let Some(serial) = revoked_serial {
                let revoked = {
                    let mut e = der_int_pos(serial);
                    e.extend(der_utctime(1_100_000_000));
                    der_seq(&e)
                };
                c.extend(der_seq(&revoked)); // SEQUENCE OF RevokedCert (len 1)
            }
            der_seq(&c)
        };

        // Sign the TBSCertList TLV bytes with RSA PKCS#1v15-SHA256.
        use rsa::pkcs1v15::SigningKey;
        use rsa::signature::{SignatureEncoding, Signer};
        let signing = SigningKey::<sha2::Sha256>::new(key);
        let sig = signing.sign(&tbs).to_bytes().to_vec();

        // CertificateList ::= SEQ { tbs, AlgId, BIT STRING }
        let mut c = tbs;
        c.extend(rsa_sha256_alg_id());
        c.extend(der_tlv(0x03, &[&[0u8][..], &sig].concat())); // BIT STRING, 0 unused bits
        der_seq(&c)
    }

    #[test]
    fn crl_revoked_and_good_paths() {
        activate_test_license();
        let cert_der = fixture("test_cert.der");
        let cert =
            x509_cert::certificate::Certificate::from_der(&cert_der).expect("fixture cert parses");
        let pool: Vec<&[u8]> = vec![&cert_der];

        // The CRL issuer must be the signer cert's real issuer Name DER —
        // `check_crl_for` matches on exact DER equality.
        use x509_cert::der::Encode;
        let issuer_der = cert
            .tbs_certificate
            .issuer
            .to_der()
            .expect("issuer Name encode");
        // The test cert's own serial — set as the revoked entry → Revoked.
        let signer_serial = cert.tbs_certificate.serial_number.as_bytes().to_vec();

        let crl = build_crl(&issuer_der, Some(&signer_serial));
        let status = pdf_core::signatures::revocation::check_crl_for(&cert, &crl, &pool, None)
            .expect("CRL check")
            .expect("status");
        assert_eq!(
            status,
            pdf_core::signatures::RevocationStatus::Revoked,
            "signer serial listed → revoked"
        );

        // Empty CRL from the same issuer → Good (verified, not listed).
        let crl = build_crl(&issuer_der, None);
        let status = pdf_core::signatures::revocation::check_crl_for(&cert, &crl, &pool, None)
            .expect("CRL check")
            .expect("status");
        assert_eq!(status, pdf_core::signatures::RevocationStatus::Good);

        // CRL from an unrelated issuer → no evidence (None → Unknown upstream).
        let unrelated = name_der("Some Other CA");
        assert_ne!(unrelated, issuer_der, "names must differ");
        let crl = build_crl(&unrelated, None);
        let status = pdf_core::signatures::revocation::check_crl_for(&cert, &crl, &pool, None)
            .expect("CRL check");
        assert!(
            status.is_none(),
            "unrelated issuer CRL must yield no evidence, got {status:?}"
        );
    }

    /// Build a BasicOCSPResponse DER signed by the test key; status per arg.
    fn build_ocsp(cert_der: &[u8], good: bool) -> Vec<u8> {
        use pdf_core::signatures::revocation::sha1_certid_hashes;
        let key = test_rsa_key();
        let cert = x509_cert::certificate::Certificate::from_der(cert_der).expect("cert");
        let (name_hash, key_hash) = sha1_certid_hashes(&cert).expect("certid hashes");

        // CertID: SEQ { sha1 AlgId, OCTET name, OCTET key, INTEGER serial }
        let cert_id = {
            let mut alg = der_oid(&[0x2b, 0x0e, 0x03, 0x02, 0x1a]); // 1.3.14.3.2.26 sha1
            alg.extend(der_tlv(0x05, b"")); // NULL
            let mut c = der_seq(&alg);
            c.extend(der_octet(&name_hash));
            c.extend(der_octet(&key_hash));
            c.extend(der_int_pos(cert.tbs_certificate.serial_number.as_bytes()));
            der_seq(&c)
        };
        // certStatus: [0] IMPLICIT NULL (good) or [1] IMPLICIT (revoked —
        // minimal: empty content degrades fine, our parser only reads the tag).
        let cert_status = if good {
            der_tlv(0x80, b"")
        } else {
            der_tlv(0x81, b"")
        };
        let single = {
            let mut c = cert_id;
            c.extend(&cert_status);
            c.extend(der_tlv(0x18, b"20261112100000Z")); // thisUpdate GeneralizedTime
            der_seq(&c)
        };
        // ResponseData: responderID [1] byName(=cert issuer Name), producedAt,
        // responses SET { single }.
        use x509_cert::der::Encode as _;
        let issuer_der = cert
            .tbs_certificate
            .issuer
            .to_der()
            .expect("issuer Name encode");
        let responder_id = der_tlv(0xa1, &issuer_der);
        let response_data = {
            let mut c = responder_id;
            c.extend(der_tlv(0x18, b"20261112100000Z")); // producedAt
            c.extend(der_set(&single));
            der_seq(&c)
        };

        // BasicOCSPResponse: SEQ { ResponseData TLV, AlgId, BIT STRING, [0] certs }
        use rsa::pkcs1v15::SigningKey;
        use rsa::signature::{SignatureEncoding, Signer};
        let signing = SigningKey::<sha2::Sha256>::new(key);
        let sig = signing.sign(&response_data).to_bytes().to_vec();
        let certs_block = {
            let set = der_set(cert_der);
            der_tlv(0xa0, &set)
        };
        let mut basic_c = response_data;
        basic_c.extend(rsa_sha256_alg_id());
        basic_c.extend(der_tlv(0x03, &[&[0u8][..], &sig].concat()));
        basic_c.extend(certs_block);
        let basic = der_seq(&basic_c);

        // OCSPResponse envelope: SEQ { ENUMERATED 0, [0] { OID basic, OCTET } }
        let response_bytes = {
            let mut c = der_oid(&[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01, 0x01]);
            c.extend(der_octet(&basic));
            der_tlv(0xa0, &der_seq(&c))
        };
        let mut c = der_tlv(0x0a, &[0u8]); // ENUMERATED 0
        c.extend(response_bytes);
        der_seq(&c)
    }

    #[test]
    fn ocsp_good_and_revoked_paths() {
        activate_test_license();
        let cert_der = fixture("test_cert.der");
        let pool: Vec<&[u8]> = vec![&cert_der];
        let cert = x509_cert::certificate::Certificate::from_der(&cert_der).expect("cert");
        let (sha1_name, sha1_key) =
            pdf_core::signatures::revocation::sha1_certid_hashes(&cert).expect("hashes");

        let basic =
            pdf_core::signatures::revocation::extract_basic_response(&build_ocsp(&cert_der, true))
                .expect("extract")
                .expect("basic response");
        assert!(
            pdf_core::signatures::revocation::verify_ocsp_signature(&basic, &pool).expect("verify"),
            "OCSP signature must verify with the embedded responder cert"
        );
        let responses =
            pdf_core::signatures::revocation::parse_ocsp_response(&basic).expect("parse singles");
        assert_eq!(responses.len(), 1);
        assert_eq!(
            pdf_core::signatures::revocation::check_ocsp_for(
                &responses,
                cert.tbs_certificate.serial_number.as_bytes(),
                &sha1_name,
                &sha1_key,
                &[0u8; 32],
                &[0u8; 32]
            ),
            pdf_core::signatures::RevocationStatus::Good
        );

        let basic =
            pdf_core::signatures::revocation::extract_basic_response(&build_ocsp(&cert_der, false))
                .expect("extract")
                .expect("basic response");
        let responses =
            pdf_core::signatures::revocation::parse_ocsp_response(&basic).expect("parse");
        assert_eq!(
            pdf_core::signatures::revocation::check_ocsp_for(
                &responses,
                cert.tbs_certificate.serial_number.as_bytes(),
                &sha1_name,
                &sha1_key,
                &[0u8; 32],
                &[0u8; 32]
            ),
            pdf_core::signatures::RevocationStatus::Revoked
        );
    }

    #[test]
    fn ocsp_tampered_response_does_not_verify() {
        activate_test_license();
        let cert_der = fixture("test_cert.der");
        let pool: Vec<&[u8]> = vec![&cert_der];
        let mut ocsp = build_ocsp(&cert_der, true);
        // Flip a byte inside the producedAt GeneralizedTime — inside the
        // signed tbsResponseData (flipping the tail would only corrupt the
        // *embedded cert copy*; the pool cert still verifies the signature).
        let pos = ocsp
            .windows(15)
            .position(|w| w == b"20261112100000Z")
            .expect("producedAt string present");
        ocsp[pos] ^= 0x01;
        let basic = pdf_core::signatures::revocation::extract_basic_response(&ocsp)
            .expect("extract")
            .expect("basic response");
        let verified = pdf_core::signatures::revocation::verify_ocsp_signature(&basic, &pool)
            .expect("verify runs");
        assert!(!verified, "tampered OCSP must not verify");
    }

    // ── Sign-time TSA (Phase A: PAdES B-T content timestamp) ────────────────

    const TSP_OID_TST_INFO: &[u8] = &[
        0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x01, 0x04,
    ];
    const TSP_OID_SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];
    const TSP_OID_CT_ATTR: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x03];
    const TSP_OID_MD_ATTR: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x04];

    /// Build a *cryptographically valid* RFC 3161 TimeStampToken signed by the
    /// test key with the test cert embedded as the TSA cert — so
    /// `revocation::verify_timestamp_token` reports `verified == true`.
    fn build_timestamp_token(digest: &[u8], nonce: u64) -> Vec<u8> {
        let key = test_rsa_key();
        let cert_der = fixture("test_cert.der");
        let cert = x509_cert::certificate::Certificate::from_der(&cert_der).expect("cert");
        use x509_cert::der::Encode as _;
        let issuer_der = cert.tbs_certificate.issuer.to_der().expect("issuer");

        // TSTInfo ::= SEQ { version, policy, messageImprint, serialNumber,
        //                    genTime, nonce }
        let tst = {
            let imprint = {
                let mut c = sha256_alg_id();
                c.extend(der_octet(digest));
                der_seq(&c)
            };
            let mut c = der_int_u32(1);
            c.extend(der_oid(b"policy-oid"));
            c.extend(imprint);
            c.extend(der_int_u32(7));
            c.extend(der_tlv(0x18, b"20261115120000Z")); // GeneralizedTime
            c.extend(der_int_pos(&nonce.to_be_bytes()));
            der_seq(&c)
        };

        // signedAttrs: contentType (id-ct-TSTInfo) + messageDigest over TSTInfo.
        use sha2::{Digest, Sha256};
        let attrs = {
            let mut a = {
                let mut x = der_oid(TSP_OID_CT_ATTR);
                x.extend(der_set(&der_oid(TSP_OID_TST_INFO)));
                der_seq(&x)
            };
            a.extend({
                let mut x = der_oid(TSP_OID_MD_ATTR);
                x.extend(der_set(&der_octet(&Sha256::digest(&tst))));
                der_seq(&x)
            });
            a
        };

        // Sign the attrs SET (RFC 5652 §5.4 re-wrap).
        use rsa::pkcs1v15::SigningKey;
        use rsa::signature::{SignatureEncoding, Signer};
        let sig = SigningKey::<Sha256>::new(key)
            .sign(&der_set(&attrs))
            .to_bytes()
            .to_vec();

        // SignerInfo: version, issuerAndSerial, digestAlg, [0] attrs, sigAlg,
        // signature.
        let signer_info = {
            let sid = {
                let mut c = issuer_der;
                c.extend(der_int_pos(cert.tbs_certificate.serial_number.as_bytes()));
                der_seq(&c)
            };
            let mut c = der_int_u32(1);
            c.extend(sid);
            c.extend(sha256_alg_id());
            c.extend(der_tlv(0xa0, &attrs));
            c.extend(rsa_sha256_alg_id());
            c.extend(der_octet(&sig));
            der_seq(&c)
        };

        // SignedData with *attached* eContent (unlike the detached PDF CMS).
        let signed_data = {
            let mut c = der_int_u32(1);
            c.extend(der_set(&sha256_alg_id()));
            let eci = {
                let mut x = der_oid(TSP_OID_TST_INFO);
                x.extend(der_tlv(0xa0, &der_octet(&tst)));
                der_seq(&x)
            };
            c.extend(eci);
            c.extend(der_tlv(0xa0, &der_set(&cert_der))); // [0] certificates
            c.extend(der_set(&signer_info));
            der_seq(&c)
        };
        let mut ci = der_oid(TSP_OID_SIGNED_DATA);
        ci.extend(der_tlv(0xa0, &signed_data));
        der_seq(&ci)
    }

    /// Mock TSA: parses the TimeStampReq, echoes imprint + nonce into a real
    /// token signed by the test key.
    struct MockTsa {
        digest_override: Option<Vec<u8>>,
    }

    fn tag(b: &[u8]) -> u8 {
        b[0]
    }

    impl pdf_core::signatures::HttpTransport for MockTsa {
        fn post(&self, _url: &str, _ct: &str, body: &[u8]) -> Result<Vec<u8>, pdf_core::PdfError> {
            // TimeStampReq ::= SEQ { INT version, SEQ imprint { algId, OCTET },
            //                        INT nonce, BOOL certReq }
            let tlv = |b: &[u8]| -> (Vec<u8>, usize) {
                let tag = b[0];
                let (len, skip) = if b[1] < 0x80 {
                    (b[1] as usize, 1)
                } else {
                    let n = (b[1] & 0x7f) as usize;
                    let mut l = 0usize;
                    for i in 0..n {
                        l = (l << 8) | b[2 + i] as usize;
                    }
                    (l, 1 + n)
                };
                (b[1 + skip..1 + skip + len].to_vec(), 1 + skip + len)
            };
            assert_eq!(tag(body), 0x30, "request is a SEQUENCE");
            let (req_val, _) = tlv(body);
            let (_, r) = tlv(&req_val); // version → r = 3
            let (mi_val, r_imprint) = tlv(&req_val[r..]); // messageImprint (rel. to r)
            let (_, r_alg) = tlv(&mi_val); // hashAlgorithm (rel. to imprint value)
            let (digest, _) = tlv(&mi_val[r_alg..]); // hashedMessage OCTET
            let (nonce_val, _) = tlv(&req_val[r + r_imprint..]); // nonce
            let mut n = 0u64;
            for &b in &nonce_val {
                n = (n << 8) | b as u64;
            }
            let digest = self.digest_override.clone().unwrap_or(digest);
            let token = build_timestamp_token(&digest, n);
            let status = der_seq(&der_int_u32(0));
            let mut c = status;
            c.extend(token);
            Ok(der_seq(&c))
        }
    }

    #[test]
    fn sign_with_content_timestamp_round_trip() {
        activate_test_license();
        let pdf = fixture("minimal.pdf");
        let private_key_der = fixture("test_key.der");
        let cert_der = fixture("test_cert.der");

        let mut opts = options();
        opts.tsa_url = Some("http://tsa.test".to_owned());
        opts.transport = Some(std::sync::Arc::new(MockTsa {
            digest_override: None,
        }));

        let signed = sign_document(&pdf, &private_key_der, &cert_der, &opts)
            .expect("sign with TSA should succeed");
        let results = verify_signatures(&signed).expect("verify");
        assert_eq!(results.len(), 1);
        let v = &results[0];
        assert!(v.signature_valid, "must verify: {:?}", v.error);
        assert_eq!(
            v.timestamp.as_deref(),
            Some("20261115120000Z"),
            "genTime must come from the content timestamp"
        );
        assert_eq!(
            v.timestamp_trusted,
            Some(true),
            "mock TSA token is signed by the embedded test cert → verified"
        );
    }

    #[test]
    fn sign_tsa_imprint_mismatch_fails_closed() {
        activate_test_license();
        let pdf = fixture("minimal.pdf");
        let private_key_der = fixture("test_key.der");
        let cert_der = fixture("test_cert.der");

        let mut opts = options();
        opts.tsa_url = Some("http://tsa.test".to_owned());
        opts.transport = Some(std::sync::Arc::new(MockTsa {
            digest_override: Some(vec![0x99u8; 32]), // wrong digest
        }));

        let err = sign_document(&pdf, &private_key_der, &cert_der, &opts)
            .expect_err("TSA token over a different digest must fail signing");
        assert!(
            err.to_string().contains("messageImprint"),
            "error must name the imprint check: {err}"
        );
    }

    #[test]
    fn sign_tsa_without_transport_fails() {
        activate_test_license();
        let pdf = fixture("minimal.pdf");
        let private_key_der = fixture("test_key.der");
        let cert_der = fixture("test_cert.der");

        let mut opts = options();
        opts.tsa_url = Some("http://tsa.test".to_owned());
        opts.transport = None;
        let err = sign_document(&pdf, &private_key_der, &cert_der, &opts)
            .expect_err("tsa_url without transport must fail");
        assert!(
            err.to_string().contains("set together"),
            "error must explain the pairing rule: {err}"
        );
    }

    #[test]
    fn sign_offline_unchanged_without_tsa_options() {
        activate_test_license();
        let pdf = fixture("minimal.pdf");
        let private_key_der = fixture("test_key.der");
        let cert_der = fixture("test_cert.der");
        let signed = sign_document(&pdf, &private_key_der, &cert_der, &options())
            .expect("offline sign still works");
        let v = &verify_signatures(&signed).expect("verify")[0];
        assert!(v.signature_valid);
        assert_eq!(v.timestamp, None, "no TSA options → no timestamp");
    }
}
