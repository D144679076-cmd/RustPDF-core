//! Integration tests for the digital signatures feature (Phase 2).
//!
//! Requires: `--features signatures`
//! Fixtures: `tests/fixtures/test_key.der`, `tests/fixtures/test_cert.der`

#[cfg(feature = "signatures")]
mod tests {
    use rectopdf::signatures::{sign_document, verify_signatures, SignatureOptions};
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
            chain_certs: Vec::new(),
            ltv_ocsps: Vec::new(),
            tsa_url: None,
            transport: None,
            pades_level: rectopdf::signatures::PadesLevel::Bb,
        }
    }

    /// Activate a test Enterprise license so `require()` passes.
    fn activate_test_license() {
        let key = rectopdf::license::test_key::encode_license_key(
            rectopdf::license::Tier::Enterprise,
            0,
            "Test Suite",
        );
        rectopdf::license::activate(
            rectopdf::license::validate_license_key(&key).expect("valid test key"),
        )
        .ok(); // ignore if already activated from another test
    }

    #[test]
    fn sign_and_verify_round_trip() {
        // Activate a test Enterprise license so require() passes.
        let key = rectopdf::license::test_key::encode_license_key(
            rectopdf::license::Tier::Enterprise,
            0,
            "Test Suite",
        );
        rectopdf::license::activate(
            rectopdf::license::validate_license_key(&key).expect("valid test key"),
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
        let key = rectopdf::license::test_key::encode_license_key(
            rectopdf::license::Tier::Enterprise,
            0,
            "Test Suite",
        );
        rectopdf::license::activate(
            rectopdf::license::validate_license_key(&key).expect("valid test key"),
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
            chain_certs: Vec::new(),
            tsa_url: None,
            transport: None,
            pades_level: rectopdf::signatures::PadesLevel::Bb,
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
            rectopdf::signatures::RevocationStatus::Unknown
        );

        // DSS structure parsed back: pools contain the signer cert, VRI key
        // matches SHA-1 of the CMS /Contents.
        use sha1::{Digest, Sha1};
        let doc = rectopdf::parser::objects::PdfDocument::parse(signed.clone())
            .expect("parse signed doc");
        let cat = doc
            .resolve(doc.trailer.get("Root").expect("Root"))
            .expect("catalog")
            .as_dict()
            .expect("catalog dict")
            .clone();
        let dss = rectopdf::signatures::parse_dss(&doc, &cat)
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
    fn find_sig_contents(doc: &rectopdf::parser::objects::PdfDocument) -> Vec<u8> {
        use rectopdf::parser::objects::PdfObject;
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

    /// Load the RSA test key (PKCS#8 DER) as an `PrivateKey`.
    fn test_rsa_key() -> rsa::PrivateKey {
        use rsa::pkcs8::DecodePrivateKey;
        let der = fixture("test_key.der");
        rsa::PrivateKey::from_pkcs8_der(&der).expect("test key parses")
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
        // `is_multiple_of` needs Rust 1.89+, above the crate MSRV (1.87).
        #[allow(clippy::manual_is_multiple_of)]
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
        build_crl_with_key(issuer_name_der, revoked_serial, test_rsa_key())
    }

    /// Variant of [`build_crl`] signed with an arbitrary key — e.g. the root
    /// CA's key for a CRL the issuer cert (chain_root.der) must verify.
    fn build_crl_with_key(
        issuer_name_der: &[u8],
        revoked_serial: Option<&[u8]>,
        key: rsa::PrivateKey,
    ) -> Vec<u8> {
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
        let signing = SigningKey::<rsa::sha2::Sha256>::new(key);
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
        let status = rectopdf::signatures::revocation::check_crl_for(&cert, &crl, &pool, None)
            .expect("CRL check")
            .expect("status");
        assert_eq!(
            status,
            rectopdf::signatures::RevocationStatus::Revoked,
            "signer serial listed → revoked"
        );

        // Empty CRL from the same issuer → Good (verified, not listed).
        let crl = build_crl(&issuer_der, None);
        let status = rectopdf::signatures::revocation::check_crl_for(&cert, &crl, &pool, None)
            .expect("CRL check")
            .expect("status");
        assert_eq!(status, rectopdf::signatures::RevocationStatus::Good);

        // CRL from an unrelated issuer → no evidence (None → Unknown upstream).
        let unrelated = name_der("Some Other CA");
        assert_ne!(unrelated, issuer_der, "names must differ");
        let crl = build_crl(&unrelated, None);
        let status = rectopdf::signatures::revocation::check_crl_for(&cert, &crl, &pool, None)
            .expect("CRL check");
        assert!(
            status.is_none(),
            "unrelated issuer CRL must yield no evidence, got {status:?}"
        );
    }

    /// Build a BasicOCSPResponse DER signed by the test key; status per arg.
    fn build_ocsp(cert_der: &[u8], good: bool) -> Vec<u8> {
        build_ocsp_for(cert_der, cert_der, good, None)
    }

    /// Issuer-aware OCSP builder: certIDs hash the *issuer's* key per
    /// RFC 6960 §4.1.1, optional RFC 8954 nonce echo in responseExtensions.
    fn build_ocsp_for(
        cert_der: &[u8],
        issuer_cert_der: &[u8],
        good: bool,
        nonce: Option<u64>,
    ) -> Vec<u8> {
        build_ocsp_signed_by(cert_der, issuer_cert_der, test_rsa_key(), good, nonce)
    }

    /// [`build_ocsp_for`] signed with an arbitrary issuer key — e.g. the
    /// intermediate CA's key for a response the issuer cert (chain_inter.der)
    /// must verify.
    fn build_ocsp_signed_by(
        cert_der: &[u8],
        issuer_cert_der: &[u8],
        key: rsa::PrivateKey,
        good: bool,
        nonce: Option<u64>,
    ) -> Vec<u8> {
        use rectopdf::signatures::revocation::sha1_certid_hashes;
        let cert = x509_cert::certificate::Certificate::from_der(cert_der).expect("cert");
        let issuer_cert =
            x509_cert::certificate::Certificate::from_der(issuer_cert_der).expect("issuer cert");
        let (name_hash, key_hash) = sha1_certid_hashes(&cert, &issuer_cert).expect("certid hashes");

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
            if let Some(n) = nonce {
                // responseExtensions [1]: Extension { OID nonce,
                // OCTET { [1] EXPLICIT INTEGER } } (RFC 8954 echo shape).
                let nonce_ext = {
                    let int = der_int_pos(&n.to_be_bytes());
                    let val = der_tlv(0xa1, &int);
                    let mut e = der_oid(&[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01, 0x02]);
                    e.extend(der_octet(&val));
                    der_seq(&e)
                };
                let exts = der_seq(&nonce_ext); // Extensions ::= SEQUENCE OF
                c.extend(der_tlv(0xa1, &exts));
            }
            der_seq(&c)
        };

        // BasicOCSPResponse: SEQ { ResponseData TLV, AlgId, BIT STRING, [0] certs }
        use rsa::pkcs1v15::SigningKey;
        use rsa::signature::{SignatureEncoding, Signer};
        let signing = SigningKey::<rsa::sha2::Sha256>::new(key);
        let sig = signing.sign(&response_data).to_bytes().to_vec();
        let certs_block = {
            // Responder cert: the test key signs the response, so embed the
            // cert carrying that key (not the subject cert).
            let set = der_set(&fixture("test_cert.der"));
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
            rectopdf::signatures::revocation::sha1_certid_hashes(&cert, &cert).expect("hashes");

        let basic =
            rectopdf::signatures::revocation::extract_basic_response(&build_ocsp(&cert_der, true))
                .expect("extract")
                .expect("basic response");
        assert!(
            rectopdf::signatures::revocation::verify_ocsp_signature(&basic, &pool).expect("verify"),
            "OCSP signature must verify with the embedded responder cert"
        );
        let responses =
            rectopdf::signatures::revocation::parse_ocsp_response(&basic).expect("parse singles");
        assert_eq!(responses.len(), 1);
        assert_eq!(
            rectopdf::signatures::revocation::check_ocsp_for(
                &responses,
                cert.tbs_certificate.serial_number.as_bytes(),
                &sha1_name,
                &sha1_key,
                &[0u8; 32],
                &[0u8; 32]
            ),
            rectopdf::signatures::RevocationStatus::Good
        );

        let basic =
            rectopdf::signatures::revocation::extract_basic_response(&build_ocsp(&cert_der, false))
                .expect("extract")
                .expect("basic response");
        let responses =
            rectopdf::signatures::revocation::parse_ocsp_response(&basic).expect("parse");
        assert_eq!(
            rectopdf::signatures::revocation::check_ocsp_for(
                &responses,
                cert.tbs_certificate.serial_number.as_bytes(),
                &sha1_name,
                &sha1_key,
                &[0u8; 32],
                &[0u8; 32]
            ),
            rectopdf::signatures::RevocationStatus::Revoked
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
        let basic = rectopdf::signatures::revocation::extract_basic_response(&ocsp)
            .expect("extract")
            .expect("basic response");
        let verified = rectopdf::signatures::revocation::verify_ocsp_signature(&basic, &pool)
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
        let sig = SigningKey::<rsa::sha2::Sha256>::new(key)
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

    /// Parse an RFC 3161 TimeStampReq → `(digest, nonce)`.
    fn parse_timestamp_request(body: &[u8]) -> (Vec<u8>, u64) {
        // TimeStampReq ::= SEQ { INT version, SEQ imprint { algId, OCTET },
        //                        INT nonce, BOOL certReq }
        let tlv = |b: &[u8]| -> (Vec<u8>, usize) {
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
        (digest, n)
    }

    /// Build a real RFC 3161 response envelope (status 0 + token) over digest.
    fn build_timestamp_response(digest: &[u8], nonce: u64) -> Vec<u8> {
        let token = build_timestamp_token(digest, nonce);
        let status = der_seq(&der_int_u32(0));
        let mut c = status;
        c.extend(token);
        der_seq(&c)
    }

    impl rectopdf::signatures::HttpTransport for MockTsa {
        fn post(&self, _url: &str, _ct: &str, body: &[u8]) -> Result<Vec<u8>, rectopdf::PdfError> {
            let (digest, n) = parse_timestamp_request(body);
            let digest = self.digest_override.clone().unwrap_or(digest);
            Ok(build_timestamp_response(&digest, n))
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
            err.to_string().contains("requires a transport"),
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

    // ── Phase B: AIA chasing — OCSP/CRL fetch over injected transport ────────

    const OCSP_NONCE_OID_BYTES: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01, 0x02];

    /// Read the INTEGER content bytes after a `02 len` header (big-endian).
    fn read_int_tlv(b: &[u8]) -> Option<u64> {
        if b.first() != Some(&0x02) {
            return None;
        }
        let len = *b.get(1)? as usize;
        let mag = b.get(2..2 + len)?;
        let mut v = 0u64;
        for &x in mag {
            v = (v << 8) | x as u64;
        }
        Some(v)
    }

    /// Locate the RFC 8954 nonce INTEGER inside a DER `OCSPRequest`:
    /// Extension { OID nonce, OCTET { [1] EXPLICIT INTEGER } }.
    fn extract_ocsp_request_nonce(body: &[u8]) -> Option<u64> {
        let pos = body
            .windows(OCSP_NONCE_OID_BYTES.len())
            .position(|w| w == OCSP_NONCE_OID_BYTES)?;
        let i = pos + OCSP_NONCE_OID_BYTES.len();
        if body.get(i) != Some(&0x04) {
            return None; // extnValue tag
        }
        let len = *body.get(i + 1)? as usize;
        let val = body.get(i + 2..i + 2 + len)?;
        if val.first() == Some(&0xa1) {
            let l2 = *val.get(1)? as usize;
            read_int_tlv(&val[2..2 + l2])
        } else {
            read_int_tlv(val)
        }
    }

    /// Mock AIA responder: POST → OCSP envelope (echoes the request nonce),
    /// GET → CRL signed by the root key. Configurable for fail-closed paths.
    /// Also serves RFC 3161 timestamp requests (B-LTA archive timestamps)
    /// when `tsa_url` is set — dispatched on the POST content type.
    struct MockAia {
        ocsp_good: bool,
        echo_nonce: bool,
        wrong_nonce: bool,
        /// Build the OCSP response for a *different* cert (certID binding test).
        respond_for: Option<Vec<u8>>,
        crl_revoked: bool,
        tsa_digest_override: Option<Vec<u8>>,
    }

    impl MockAia {
        fn good() -> Self {
            Self {
                ocsp_good: true,
                echo_nonce: true,
                wrong_nonce: false,
                respond_for: None,
                crl_revoked: false,
                tsa_digest_override: None,
            }
        }
    }

    impl rectopdf::signatures::HttpTransport for MockAia {
        fn post(&self, _url: &str, ct: &str, body: &[u8]) -> Result<Vec<u8>, rectopdf::PdfError> {
            // TSA path (B-LTA archive timestamps share the transport).
            if ct.contains("timestamp") {
                let (digest, n) = parse_timestamp_request(body);
                let digest = self.tsa_digest_override.clone().unwrap_or(digest);
                return Ok(build_timestamp_response(&digest, n));
            }

            let nonce = extract_ocsp_request_nonce(body);
            let echo = if !self.echo_nonce {
                None
            } else if self.wrong_nonce {
                Some(nonce.unwrap_or(0) ^ 0xdead_beef)
            } else {
                nonce
            };
            let target = self
                .respond_for
                .clone()
                .unwrap_or_else(|| fixture("chain_aia_leaf.der"));
            Ok(build_ocsp_for(
                &target,
                &fixture("chain_root.der"),
                self.ocsp_good,
                echo,
            ))
        }

        fn get(&self, _url: &str) -> Result<Vec<u8>, rectopdf::PdfError> {
            use rsa::pkcs8::DecodePrivateKey;
            let root = x509_cert::certificate::Certificate::from_der(&fixture("chain_root.der"))
                .expect("root");
            let subject = x509_cert::der::Encode::to_der(&root.tbs_certificate.subject)
                .expect("root subject");
            let root_key =
                rsa::PrivateKey::from_pkcs8_der(&fixture("chain_root_key.der")).expect("root key");
            let leaf =
                x509_cert::certificate::Certificate::from_der(&fixture("chain_aia_leaf.der"))
                    .expect("leaf");
            let revoked = if self.crl_revoked {
                Some(leaf.tbs_certificate.serial_number.as_bytes().to_vec())
            } else {
                None
            };
            Ok(build_crl_with_key(&subject, revoked.as_deref(), root_key))
        }
    }

    fn aia_leaf_and_root() -> (
        x509_cert::certificate::Certificate,
        x509_cert::certificate::Certificate,
    ) {
        (
            x509_cert::certificate::Certificate::from_der(&fixture("chain_aia_leaf.der"))
                .expect("leaf"),
            x509_cert::certificate::Certificate::from_der(&fixture("chain_root.der"))
                .expect("root"),
        )
    }

    #[test]
    fn fetch_ocsp_good_and_revoked_round_trip() {
        let (leaf, root) = aia_leaf_and_root();
        let mock = MockAia::good();
        let f = rectopdf::signatures::fetch_ocsp(
            &leaf,
            &root,
            "http://ocsp.example.test/ocsp",
            &mock,
            Some(0x0102030405060708),
            &[],
        )
        .expect("OCSP fetch must succeed");
        assert_eq!(f.status, rectopdf::signatures::RevocationStatus::Good);
        assert!(!f.response_der.is_empty(), "envelope DER is cacheable");

        let mock = MockAia {
            ocsp_good: false,
            ..MockAia::good()
        };
        let f = rectopdf::signatures::fetch_ocsp(
            &leaf,
            &root,
            "http://ocsp.example.test/ocsp",
            &mock,
            Some(0x0102030405060708),
            &[],
        )
        .expect("revoked fetch must succeed");
        assert_eq!(f.status, rectopdf::signatures::RevocationStatus::Revoked);
    }

    #[test]
    fn fetch_ocsp_certid_binding_fails_closed() {
        let (leaf, root) = aia_leaf_and_root();
        // Responder replies about a *different* certificate — must be rejected.
        let mock = MockAia {
            respond_for: Some(fixture("test_cert.der")),
            ..MockAia::good()
        };
        let err = rectopdf::signatures::fetch_ocsp(
            &leaf,
            &root,
            "http://ocsp.example.test/ocsp",
            &mock,
            Some(0x0102030405060708),
            &[],
        )
        .expect_err("mismatched certID must fail closed");
        assert!(
            err.to_string().contains("does not cover"),
            "error must name the binding failure: {err}"
        );
    }

    #[test]
    fn fetch_ocsp_nonce_not_echoed_fails() {
        let (leaf, root) = aia_leaf_and_root();
        let mock = MockAia {
            echo_nonce: false,
            ..MockAia::good()
        };
        let err = rectopdf::signatures::fetch_ocsp(
            &leaf,
            &root,
            "http://ocsp.example.test/ocsp",
            &mock,
            Some(0x0102030405060708),
            &[],
        )
        .expect_err("missing nonce echo must fail");
        assert!(err.to_string().contains("not echoed"), "{err}");
    }

    #[test]
    fn fetch_ocsp_nonce_mismatch_fails() {
        let (leaf, root) = aia_leaf_and_root();
        let mock = MockAia {
            wrong_nonce: true,
            ..MockAia::good()
        };
        let err = rectopdf::signatures::fetch_ocsp(
            &leaf,
            &root,
            "http://ocsp.example.test/ocsp",
            &mock,
            Some(0x0102030405060708),
            &[],
        )
        .expect_err("wrong nonce echo must fail");
        assert!(err.to_string().contains("mismatch"), "{err}");
    }

    #[test]
    fn fetch_crl_good_and_revoked_round_trip() {
        let (leaf, root) = aia_leaf_and_root();
        let mock = MockAia::good();
        let (der, status) = rectopdf::signatures::fetch_crl(
            &leaf,
            &root,
            "http://crl.example.test/aia_leaf.crl",
            &mock,
            None,
        )
        .expect("CRL fetch must succeed");
        assert!(!der.is_empty());
        assert_eq!(status, rectopdf::signatures::RevocationStatus::Good);

        let mock = MockAia {
            crl_revoked: true,
            ..MockAia::good()
        };
        let (_, status) = rectopdf::signatures::fetch_crl(
            &leaf,
            &root,
            "http://crl.example.test/aia_leaf.crl",
            &mock,
            None,
        )
        .expect("revoked CRL fetch must succeed");
        assert_eq!(status, rectopdf::signatures::RevocationStatus::Revoked);
    }

    #[test]
    fn verify_with_transport_resolves_revocation_good() {
        activate_test_license();
        let pdf = fixture("minimal.pdf");
        let private_key_der = fixture("chain_aia_leaf_key.der");
        let cert_der = fixture("chain_aia_leaf.der");

        let mut opts = options();
        opts.chain_certs = vec![fixture("chain_root.der")];
        let signed =
            sign_document(&pdf, &private_key_der, &cert_der, &opts).expect("sign with chain");

        // Offline: no embedded material → Unknown. With transport: fetched
        // OCSP says Good.
        let offline = verify_signatures(&signed).expect("offline verify");
        assert_eq!(
            offline[0].revocation,
            rectopdf::signatures::RevocationStatus::Unknown
        );
        let mock = MockAia::good();
        let results = rectopdf::signatures::verify_signatures_with_transport(&signed, &mock)
            .expect("transport verify");
        assert!(results[0].signature_valid, "{:?}", results[0].error);
        assert_eq!(
            results[0].revocation,
            rectopdf::signatures::RevocationStatus::Good,
            "fetched OCSP must resolve revocation"
        );
    }

    #[test]
    fn verify_with_transport_revoked_wins() {
        activate_test_license();
        let pdf = fixture("minimal.pdf");
        let private_key_der = fixture("chain_aia_leaf_key.der");
        let cert_der = fixture("chain_aia_leaf.der");

        let mut opts = options();
        opts.chain_certs = vec![fixture("chain_root.der")];
        let signed =
            sign_document(&pdf, &private_key_der, &cert_der, &opts).expect("sign with chain");

        let mock = MockAia {
            crl_revoked: true,
            ..MockAia::good()
        };
        let results = rectopdf::signatures::verify_signatures_with_transport(&signed, &mock)
            .expect("transport verify");
        assert_eq!(
            results[0].revocation,
            rectopdf::signatures::RevocationStatus::Revoked,
            "revoked CRL must be a hard verdict"
        );
    }

    #[test]
    fn ltv_transport_sign_populates_dss_pools() {
        activate_test_license();
        let pdf = fixture("minimal.pdf");
        let private_key_der = fixture("chain_aia_leaf_key.der");
        let cert_der = fixture("chain_aia_leaf.der");

        let mut opts = ltv_options();
        opts.chain_certs = vec![fixture("chain_root.der")];
        opts.transport = Some(std::sync::Arc::new(MockAia::good()));
        let signed = sign_document(&pdf, &private_key_der, &cert_der, &opts)
            .expect("LTV sign with transport");

        let doc = rectopdf::parser::objects::PdfDocument::parse(signed.clone())
            .expect("parse signed doc");
        let cat = doc
            .resolve(doc.trailer.get("Root").expect("Root"))
            .expect("catalog")
            .as_dict()
            .expect("catalog dict")
            .clone();
        let dss = rectopdf::signatures::parse_dss(&doc, &cat)
            .expect("DSS parse")
            .expect("DSS present");
        assert_eq!(dss.ocsps.len(), 1, "fetched OCSP cached in /OCSPs");
        assert_eq!(dss.crls.len(), 1, "fetched CRL cached in /CRLs");

        // The cached material is usable offline afterwards: a plain verify
        // now resolves revocation from the DSS pools (no transport).
        let results = verify_signatures(&signed).expect("offline verify after LTV");
        assert!(results[0].signature_valid, "{:?}", results[0].error);
        assert_eq!(
            results[0].revocation,
            rectopdf::signatures::RevocationStatus::Good,
            "DSS-cached fetched material must verify offline"
        );
    }

    // ── Phase D: PAdES profile layer + DocTimeStamp ──────────────────────────

    #[test]
    fn pades_b_b_round_trip_reports_baseline() {
        activate_test_license();
        let pdf = fixture("minimal.pdf");
        let signed = sign_document(
            &pdf,
            &fixture("test_key.der"),
            &fixture("test_cert.der"),
            &options(),
        )
        .expect("B-B sign");
        let v = &verify_signatures(&signed).expect("verify")[0];
        assert!(v.signature_valid);
        assert_eq!(v.pades_level, rectopdf::signatures::PadesLevel::Bb);
        assert!(!v.doc_timestamp);
    }

    #[test]
    fn pades_b_t_round_trip_with_tsa() {
        activate_test_license();
        let pdf = fixture("minimal.pdf");
        let mut opts = options();
        opts.pades_level = rectopdf::signatures::PadesLevel::Bt;
        opts.tsa_url = Some("http://tsa.test".to_owned());
        opts.transport = Some(std::sync::Arc::new(MockTsa {
            digest_override: None,
        }));
        let signed = sign_document(
            &pdf,
            &fixture("test_key.der"),
            &fixture("test_cert.der"),
            &opts,
        )
        .expect("B-T sign");
        let v = &verify_signatures(&signed).expect("verify")[0];
        assert!(v.signature_valid, "{:?}", v.error);
        assert_eq!(v.pades_level, rectopdf::signatures::PadesLevel::Bt);
        assert_eq!(v.timestamp_trusted, Some(true));
    }

    #[test]
    fn pades_b_t_requires_tsa_url() {
        activate_test_license();
        let pdf = fixture("minimal.pdf");
        let mut opts = options();
        opts.pades_level = rectopdf::signatures::PadesLevel::Bt;
        let err = sign_document(
            &pdf,
            &fixture("test_key.der"),
            &fixture("test_cert.der"),
            &opts,
        )
        .expect_err("B-T without TSA must fail");
        assert!(err.to_string().contains("requires tsa_url"), "{err}");
    }

    #[test]
    fn pades_b_lt_requires_ltv() {
        activate_test_license();
        let pdf = fixture("minimal.pdf");
        let mut opts = options();
        opts.pades_level = rectopdf::signatures::PadesLevel::Blt;
        opts.tsa_url = Some("http://tsa.test".to_owned());
        opts.transport = Some(std::sync::Arc::new(MockTsa {
            digest_override: None,
        }));
        let err = sign_document(
            &pdf,
            &fixture("test_key.der"),
            &fixture("test_cert.der"),
            &opts,
        )
        .expect_err("B-LT without ltv must fail");
        assert!(err.to_string().contains("requires ltv"), "{err}");
    }

    #[test]
    fn pades_b_lt_round_trip() {
        activate_test_license();
        let pdf = fixture("minimal.pdf");
        let mut opts = ltv_options();
        opts.pades_level = rectopdf::signatures::PadesLevel::Blt;
        opts.tsa_url = Some("http://tsa.test".to_owned());
        opts.chain_certs = vec![fixture("chain_root.der")];
        opts.transport = Some(std::sync::Arc::new(MockAia::good()));
        let signed = sign_document(
            &pdf,
            &fixture("chain_aia_leaf_key.der"),
            &fixture("chain_aia_leaf.der"),
            &opts,
        )
        .expect("B-LT sign");
        let v = &verify_signatures(&signed).expect("verify")[0];
        assert!(v.signature_valid, "{:?}", v.error);
        assert_eq!(v.timestamp_trusted, Some(true));
        assert_eq!(
            v.revocation,
            rectopdf::signatures::RevocationStatus::Good,
            "fetched OCSP/CRL cached in the DSS"
        );
        assert_eq!(v.pades_level, rectopdf::signatures::PadesLevel::Blt);
        assert!(!v.doc_timestamp);
    }

    #[test]
    fn pades_b_lta_round_trip_with_archive_timestamp() {
        activate_test_license();
        let pdf = fixture("minimal.pdf");
        let mut opts = ltv_options();
        opts.pades_level = rectopdf::signatures::PadesLevel::Blta;
        opts.tsa_url = Some("http://tsa.test".to_owned());
        opts.chain_certs = vec![fixture("chain_root.der")];
        opts.transport = Some(std::sync::Arc::new(MockAia::good()));
        let signed = sign_document(
            &pdf,
            &fixture("chain_aia_leaf_key.der"),
            &fixture("chain_aia_leaf.der"),
            &opts,
        )
        .expect("B-LTA sign");
        let results = verify_signatures(&signed).expect("verify");
        assert_eq!(results.len(), 2, "signature + archive DocTimeStamp");
        let sig = &results[0];
        let ts = &results[1];
        assert!(sig.signature_valid, "{:?}", sig.error);
        assert_eq!(
            sig.pades_level,
            rectopdf::signatures::PadesLevel::Blta,
            "B-LT signature upgraded by the archive timestamp"
        );
        assert!(ts.doc_timestamp, "second entry is the archive DocTimeStamp");
        assert!(
            ts.signature_valid,
            "imprint covers the ByteRange: {:?}",
            ts.error
        );
        assert_eq!(ts.timestamp_trusted, Some(true));
        assert!(ts.covers_whole_file, "DocTimeStamp covers the full file");
        assert!(ts.signer_name.is_some(), "TSA cert CN surfaced");
    }

    #[test]
    fn doc_timestamp_standalone_appends_and_verifies() {
        activate_test_license();
        let pdf = fixture("minimal.pdf");
        let signed = sign_document(
            &pdf,
            &fixture("test_key.der"),
            &fixture("test_cert.der"),
            &options(),
        )
        .expect("B-B sign first");

        let transport = MockTsa {
            digest_override: None,
        };
        let archived =
            rectopdf::signatures::add_archive_timestamp(&signed, "http://tsa.test", &transport)
                .expect("archive timestamp appended");
        // Field name auto-picked; a second call must not collide.
        let archived2 =
            rectopdf::signatures::add_archive_timestamp(&archived, "http://tsa.test", &transport)
                .expect("second archive timestamp appended");

        let results = verify_signatures(&archived2).expect("verify");
        assert_eq!(results.len(), 3, "sig + 2 archive timestamps");
        assert!(results[1].doc_timestamp && results[2].doc_timestamp);
        assert!(results[2].signature_valid, "{:?}", results[2].error);
        assert_eq!(
            results[0].pades_level,
            rectopdf::signatures::PadesLevel::Bb,
            "archive timestamps do not upgrade below B-LT"
        );
    }

    #[test]
    fn doc_timestamp_imprint_mismatch_fails_closed() {
        activate_test_license();
        let pdf = fixture("minimal.pdf");
        let signed = sign_document(
            &pdf,
            &fixture("test_key.der"),
            &fixture("test_cert.der"),
            &options(),
        )
        .expect("sign");
        let transport = MockTsa {
            digest_override: None,
        };
        let archived =
            rectopdf::signatures::add_archive_timestamp(&signed, "http://tsa.test", &transport)
                .expect("append");

        // Tamper a byte covered by the DocTimeStamp's ByteRange: the token
        // itself is untouched (its CMS still verifies) but the imprint no
        // longer covers the ByteRange → reported invalid.
        let mut tampered = archived.clone();
        let at = 20; // inside the binary comment line — covered by range1,
                     // never part of a hex string or structural token
        tampered[at] ^= 0xff;
        let results = verify_signatures(&tampered).expect("verify runs");
        let ts = results
            .iter()
            .find(|r| r.doc_timestamp)
            .expect("DocTimeStamp entry");
        assert!(
            !ts.signature_valid,
            "imprint mismatch must fail the DocTimeStamp"
        );
    }

    #[test]
    fn pades_downgrade_reported_when_material_missing() {
        // Derived levels only claim what the material proves: a B-LT-shaped
        // signature whose revocation material is unusable reports B-T, and a
        // B-T whose timestamp does not verify reports B-B. The doc-timestamp
        // upgrade path is covered separately (refuses < B-LT).
        assert_eq!(
            rectopdf::signatures::detect_level(true, false),
            rectopdf::signatures::PadesLevel::Bt
        );
        assert_eq!(
            rectopdf::signatures::detect_level(false, true),
            rectopdf::signatures::PadesLevel::Bb
        );
        assert_eq!(
            rectopdf::signatures::upgrade_with_archive_timestamp(
                rectopdf::signatures::PadesLevel::Bt
            ),
            rectopdf::signatures::PadesLevel::Bt,
            "archive timestamp over B-T never claims B-LTA"
        );
    }

    // ── Phase E: WASM sign-options JSON bridge + Part 1 exit criterion ──────

    #[test]
    fn sign_options_json_round_trip() {
        activate_test_license();
        let pdf = fixture("minimal.pdf");

        // Offline B-B straight from the options JSON.
        let opts = rectopdf::signatures::options_json::parse_sign_options_json(
            r#"{"field_name":"JsonSig","rect":[10,10,200,50],"reason":"via json"}"#,
        )
        .expect("parse");
        assert_eq!(opts.field_name, "JsonSig");
        assert_eq!(opts.rect, [10.0, 10.0, 200.0, 50.0]);
        let signed = sign_document(
            &pdf,
            &fixture("test_key.der"),
            &fixture("test_cert.der"),
            &opts,
        )
        .expect("sign from JSON options");
        let v = &verify_signatures(&signed).expect("verify")[0];
        assert!(v.signature_valid, "{:?}", v.error);
        assert_eq!(v.pades_level, rectopdf::signatures::PadesLevel::Bb);

        // B-T from JSON — the transport is injected after parsing (the JSON
        // layer never carries it; the wasm host attaches the JS callback).
        let mut opts = rectopdf::signatures::options_json::parse_sign_options_json(
            r#"{"rect":[10,10,200,50],"tsa_url":"http://tsa.test","pades_level":"B-T"}"#,
        )
        .expect("parse");
        opts.transport = Some(std::sync::Arc::new(MockTsa {
            digest_override: None,
        }));
        let signed = sign_document(
            &pdf,
            &fixture("test_key.der"),
            &fixture("test_cert.der"),
            &opts,
        )
        .expect("B-T sign from JSON options");
        let v = &verify_signatures(&signed).expect("verify")[0];
        assert!(v.signature_valid, "{:?}", v.error);
        assert_eq!(v.pades_level, rectopdf::signatures::PadesLevel::Bt);
        assert_eq!(v.timestamp_trusted, Some(true));
    }

    /// Part 1 exit criterion: fixture chain → `pades_level: B-LT`,
    /// `trust: Trusted`, `revocation: Good` in a single verify.
    ///
    /// Signs with a leaf issued by the pathlen:0 intermediate (3-level path
    /// leaf → inter → root), carries intermediate + root as chain certs,
    /// supplies the issuer-signed OCSP out-of-band (the fixture has no AIA),
    /// takes a real RFC 3161 content timestamp, and anchors verification to
    /// the bundled test root via an explicit [`TrustStore`].
    #[test]
    fn part1_exit_b_lt_trusted_good_with_anchored_root() {
        use rsa::pkcs8::DecodePrivateKey;
        activate_test_license();
        let pdf = fixture("minimal.pdf");

        let mut opts = ltv_options();
        opts.pades_level = rectopdf::signatures::PadesLevel::Blt;
        opts.tsa_url = Some("http://tsa.test".to_owned());
        opts.chain_certs = vec![fixture("chain_inter.der"), fixture("chain_root.der")];
        let inter_key = rsa::PrivateKey::from_pkcs8_der(&fixture("chain_inter_key.der"))
            .expect("intermediate key parses");
        opts.ltv_ocsps = vec![build_ocsp_signed_by(
            &fixture("chain_inter_leaf.der"),
            &fixture("chain_inter.der"),
            inter_key,
            true,
            None,
        )];
        opts.transport = Some(std::sync::Arc::new(MockTsa {
            digest_override: None,
        }));

        let signed = sign_document(
            &pdf,
            &fixture("chain_inter_leaf_key.der"),
            &fixture("chain_inter_leaf.der"),
            &opts,
        )
        .expect("B-LT sign with an intermediate-issued cert");

        let store = rectopdf::signatures::TrustStore::from_cert_ders(&[&fixture("chain_root.der")]);
        let results = rectopdf::signatures::verify_signatures_with_store(&signed, &store, None)
            .expect("verify");
        let v = &results[0];
        assert!(v.signature_valid, "{:?}", v.error);
        assert_eq!(
            v.pades_level,
            rectopdf::signatures::PadesLevel::Blt,
            "trusted timestamp + embedded revocation material → B-LT"
        );
        let chain = v.chain.as_ref().expect("chain outcome");
        assert_eq!(
            chain.trust,
            rectopdf::signatures::TrustLevel::Trusted,
            "root bundled as an explicit trust anchor"
        );
        assert_eq!(
            v.revocation,
            rectopdf::signatures::RevocationStatus::Good,
            "issuer-signed OCSP cached in the DSS"
        );
        assert_eq!(v.timestamp_trusted, Some(true), "real RFC 3161 token");
    }
}
