//! Minimal hand-written bindings to the system MIT Kerberos GSSAPI.
//!
//! Only the calls needed by the SASL GSSAPI mechanism are bound. The crate
//! links the MIT `gssapi_krb5` library; it does not read Kerberos files or
//! implement any Kerberos cryptography itself.
//!
//! The bindings are hand-written instead of generated with `bindgen` so that
//! building this crate needs the GSSAPI development headers and library but no
//! C toolchain or `libclang`.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fmt;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};

use hive_metastore::error::AuthErrorKind;

use crate::flags::GssUint;

#[repr(C)]
pub(crate) struct GssBufferDesc {
    pub length: usize,
    pub value: *mut c_void,
}

#[repr(C)]
pub(crate) struct GssOidDesc {
    pub length: GssUint,
    pub elements: *mut c_void,
}

pub(crate) type GssOid = *mut GssOidDesc;
pub(crate) type GssName = *mut c_void;
pub(crate) type GssCred = *mut c_void;
pub(crate) type GssCtx = *mut c_void;
pub(crate) type GssQop = GssUint;
pub(crate) type GssCredUsage = c_int;

#[repr(C)]
pub(crate) struct GssKeyValueElement {
    pub key: *const c_char,
    pub value: *const c_char,
}

#[repr(C)]
pub(crate) struct GssKeyValueSet {
    pub count: GssUint,
    pub elements: *mut GssKeyValueElement,
}

pub(crate) const GSS_S_COMPLETE: GssUint = 0;
pub(crate) const GSS_S_CONTINUE_NEEDED: GssUint = 1;
pub(crate) const GSS_S_FAILURE: GssUint = 13 << 16;

pub(crate) const GSS_C_INITIATE: GssCredUsage = 1;
pub(crate) const GSS_C_INDEFINITE: GssUint = u32::MAX;
pub(crate) const GSS_C_QOP_DEFAULT: GssQop = 0;

const GSS_C_GSS_CODE: c_int = 1;
const GSS_C_MECH_CODE: c_int = 2;

#[link(name = "krb5")]
unsafe extern "C" {
    fn krb5_init_context(context: *mut *mut c_void) -> i32;
    fn krb5_free_context(context: *mut c_void);
    fn krb5_get_default_realm(context: *mut c_void, realm: *mut *mut c_char) -> i32;
    fn krb5_free_default_realm(context: *mut c_void, realm: *mut c_char);
    fn krb5_cc_resolve(context: *mut c_void, name: *const c_char, cache: *mut *mut c_void) -> i32;
    fn krb5_cc_get_principal(
        context: *mut c_void,
        cache: *mut c_void,
        principal: *mut *mut c_void,
    ) -> i32;
    fn krb5_free_principal(context: *mut c_void, principal: *mut c_void);
    fn krb5_cc_close(context: *mut c_void, cache: *mut c_void) -> i32;
    fn krb5_cc_destroy(context: *mut c_void, cache: *mut c_void) -> i32;
}

#[cfg(test)]
#[link(name = "krb5")]
unsafe extern "C" {
    fn krb5_parse_name(
        context: *mut c_void,
        name: *const c_char,
        principal: *mut *mut c_void,
    ) -> i32;
    fn krb5_cc_initialize(context: *mut c_void, cache: *mut c_void, principal: *mut c_void) -> i32;
    fn krb5_build_principal(
        context: *mut c_void,
        principal: *mut *mut c_void,
        realm_len: std::ffi::c_uint,
        realm: *const c_char,
        ...
    ) -> i32;
    fn krb5_unparse_name(
        context: *mut c_void,
        principal: *mut c_void,
        name: *mut *mut c_char,
    ) -> i32;
    fn krb5_free_unparsed_name(context: *mut c_void, name: *mut c_char);
}

#[link(name = "gssapi_krb5")]
unsafe extern "C" {
    static GSS_KRB5_NT_PRINCIPAL_NAME: GssOid;

    fn gss_import_name(
        minor_status: *mut GssUint,
        input_name_buffer: *mut GssBufferDesc,
        input_name_type: GssOid,
        output_name: *mut GssName,
    ) -> GssUint;

    fn gss_release_name(minor_status: *mut GssUint, input_name: *mut GssName) -> GssUint;

    fn gss_acquire_cred(
        minor_status: *mut GssUint,
        desired_name: GssName,
        time_req: GssUint,
        desired_mechs: *mut c_void,
        cred_usage: GssCredUsage,
        output_cred_handle: *mut GssCred,
        actual_mechs: *mut *mut c_void,
        time_rec: *mut GssUint,
    ) -> GssUint;

    fn gss_acquire_cred_from(
        minor_status: *mut GssUint,
        desired_name: GssName,
        time_req: GssUint,
        desired_mechs: *mut c_void,
        cred_usage: GssCredUsage,
        cred_store: *const GssKeyValueSet,
        output_cred_handle: *mut GssCred,
        actual_mechs: *mut *mut c_void,
        time_rec: *mut GssUint,
    ) -> GssUint;

    fn gss_release_cred(minor_status: *mut GssUint, cred_handle: *mut GssCred) -> GssUint;

    fn gss_init_sec_context(
        minor_status: *mut GssUint,
        claimant_cred_handle: GssCred,
        context_handle: *mut GssCtx,
        target_name: GssName,
        mech_type: GssOid,
        req_flags: GssUint,
        time_req: GssUint,
        input_chan_bindings: *mut c_void,
        input_token: *mut GssBufferDesc,
        actual_mech_type: *mut GssOid,
        output_token: *mut GssBufferDesc,
        ret_flags: *mut GssUint,
        time_rec: *mut GssUint,
    ) -> GssUint;

    fn gss_delete_sec_context(
        minor_status: *mut GssUint,
        context_handle: *mut GssCtx,
        output_token: *mut GssBufferDesc,
    ) -> GssUint;

    fn gss_wrap(
        minor_status: *mut GssUint,
        context_handle: GssCtx,
        conf_req_flag: c_int,
        qop_req: GssQop,
        input_message_buffer: *mut GssBufferDesc,
        conf_state: *mut c_int,
        output_message_buffer: *mut GssBufferDesc,
    ) -> GssUint;

    fn gss_unwrap(
        minor_status: *mut GssUint,
        context_handle: GssCtx,
        input_message_buffer: *mut GssBufferDesc,
        output_message_buffer: *mut GssBufferDesc,
        conf_state: *mut c_int,
        qop_state: *mut GssQop,
    ) -> GssUint;

    fn gss_wrap_size_limit(
        minor_status: *mut GssUint,
        context_handle: GssCtx,
        conf_req_flag: c_int,
        qop_req: GssQop,
        req_output_size: GssUint,
        max_input_size: *mut GssUint,
    ) -> GssUint;

    fn gss_release_buffer(minor_status: *mut GssUint, buffer: *mut GssBufferDesc) -> GssUint;

    fn gss_display_status(
        minor_status: *mut GssUint,
        status_value: GssUint,
        status_type: c_int,
        mech_type: GssOid,
        message_context: *mut GssUint,
        status_string: *mut GssBufferDesc,
    ) -> GssUint;
}

/// The stage of a GSSAPI call that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    Import,
    Credential,
    Realm,
    Init,
    Wrap,
    Unwrap,
}

impl Stage {
    fn auth_kind(self) -> AuthErrorKind {
        match self {
            Self::Import | Self::Credential | Self::Realm => AuthErrorKind::Identity,
            Self::Init => AuthErrorKind::Negotiation,
            Self::Wrap | Self::Unwrap => AuthErrorKind::MessageProtection,
        }
    }
}

/// A GSSAPI failure with the implementation's human-readable status.
pub(crate) struct GssError {
    stage: Stage,
    status: GssUint,
    message: String,
}

impl GssError {
    fn new(stage: Stage, status: GssUint, minor: GssUint) -> Self {
        Self {
            stage,
            status,
            message: describe_status(status, minor),
        }
    }

    pub(crate) fn config(stage: Stage, message: impl Into<String>) -> Self {
        Self {
            stage,
            status: GSS_S_FAILURE,
            message: message.into(),
        }
    }

    pub(crate) fn auth_kind(&self) -> AuthErrorKind {
        self.stage.auth_kind()
    }
}

impl fmt::Display for GssError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GssError {}

impl fmt::Debug for GssError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GssError")
            .field("stage", &self.stage)
            .field("status", &format_args!("0x{:08x}", self.status))
            .field("message", &self.message)
            .finish()
    }
}

fn describe_status(status: GssUint, minor: GssUint) -> String {
    let mut messages = Vec::new();
    if status != GSS_S_COMPLETE {
        messages.extend(status_messages(status, GSS_C_GSS_CODE));
    }
    if minor != 0 {
        messages.extend(status_messages(minor, GSS_C_MECH_CODE));
    }
    if messages.is_empty() {
        return format!("GSSAPI status 0x{status:08x} (minor 0x{minor:08x})");
    }
    format!(
        "{} (major 0x{status:08x}, minor 0x{minor:08x})",
        messages.join(": ")
    )
}

fn status_messages(code: GssUint, status_type: c_int) -> Vec<String> {
    let mut messages = Vec::new();
    let mut context = 0;
    // A status may be split into several messages. The loop is bounded so a
    // faulty implementation cannot spin forever.
    for _ in 0..8 {
        let mut minor = 0;
        let mut buffer = OwnedBuffer::empty();
        let status = unsafe {
            gss_display_status(
                &mut minor,
                code,
                status_type,
                ptr::null_mut(),
                &mut context,
                buffer.raw_mut(),
            )
        };
        if status != GSS_S_COMPLETE {
            break;
        }
        messages.push(buffer.to_string_lossy());
        if context == 0 {
            break;
        }
    }
    messages
}

/// An owned GSSAPI buffer that is released with `gss_release_buffer`.
struct OwnedBuffer {
    raw: GssBufferDesc,
}

impl OwnedBuffer {
    fn empty() -> Self {
        Self {
            raw: GssBufferDesc {
                length: 0,
                value: ptr::null_mut(),
            },
        }
    }

    fn raw_mut(&mut self) -> *mut GssBufferDesc {
        &mut self.raw
    }

    fn as_slice(&self) -> &[u8] {
        if self.raw.value.is_null() || self.raw.length == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.raw.value.cast::<u8>(), self.raw.length) }
        }
    }

    fn to_string_lossy(&self) -> String {
        String::from_utf8_lossy(self.as_slice()).into_owned()
    }

    fn into_vec(self) -> Vec<u8> {
        self.as_slice().to_vec()
    }
}

impl Drop for OwnedBuffer {
    fn drop(&mut self) {
        if self.raw.value.is_null() {
            return;
        }
        let mut minor = 0;
        unsafe {
            gss_release_buffer(&mut minor, &mut self.raw);
        }
    }
}

/// A GSSAPI name imported from a principal string.
pub(crate) struct Name {
    raw: GssName,
}

impl Name {
    pub(crate) fn principal(principal: &str) -> Result<Self, GssError> {
        let oid = unsafe { GSS_KRB5_NT_PRINCIPAL_NAME };
        Self::import(principal, oid)
    }

    fn import(value: &str, oid: GssOid) -> Result<Self, GssError> {
        let value = CString::new(value).map_err(|_| {
            GssError::config(Stage::Import, "a GSSAPI name must not contain a NUL byte")
        })?;
        let mut buffer = GssBufferDesc {
            length: value.as_bytes().len(),
            value: value.as_ptr().cast_mut().cast(),
        };
        let mut name: GssName = ptr::null_mut();
        let mut minor = 0;
        let status = unsafe { gss_import_name(&mut minor, &mut buffer, oid, &mut name) };
        if status != GSS_S_COMPLETE {
            return Err(GssError::new(Stage::Import, status, minor));
        }
        Ok(Self { raw: name })
    }
}

impl Drop for Name {
    fn drop(&mut self) {
        if self.raw.is_null() {
            return;
        }
        let mut minor = 0;
        unsafe {
            gss_release_name(&mut minor, &mut self.raw);
        }
    }
}

/// Returns the default realm from the system Kerberos configuration.
///
/// A service principal template without an explicit realm is completed with
/// this value. Using the configured default realm avoids a DNS realm lookup,
/// which can resolve a loopback or short host name to an unrelated realm.
pub(crate) fn default_realm() -> Result<String, GssError> {
    let mut context: *mut c_void = ptr::null_mut();
    let mut status = unsafe { krb5_init_context(&mut context) };
    if status != 0 || context.is_null() {
        return Err(GssError::config(
            Stage::Realm,
            format!("could not initialize the Kerberos configuration (krb5 error {status})"),
        ));
    }
    let mut realm: *mut c_char = ptr::null_mut();
    status = unsafe { krb5_get_default_realm(context, &mut realm) };
    if status != 0 || realm.is_null() {
        unsafe { krb5_free_context(context) };
        return Err(GssError::config(
            Stage::Realm,
            format!(
                "no default Kerberos realm is configured (krb5 error {status}); \
                 set default_realm in krb5.conf or use a service principal with an explicit realm"
            ),
        ));
    }
    let value = unsafe { std::ffi::CStr::from_ptr(realm) }
        .to_string_lossy()
        .into_owned();
    unsafe {
        krb5_free_default_realm(context, realm);
        krb5_free_context(context);
    }
    Ok(value)
}

static KEYTAB_CCACHE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A ccache handle owned by this crate.
///
/// `owned` distinguishes a private memory cache, which must be destroyed, from
/// a caller's cache, which is only closed. The handle keeps the krb5 context
/// alive so destruction is valid even after the credential is released.
struct Ccache {
    context: *mut c_void,
    raw: *mut c_void,
    owned: bool,
}

impl Ccache {
    fn resolve(name: &CStr, owned: bool) -> Result<Self, GssError> {
        let mut context = ptr::null_mut();
        let mut status = unsafe { krb5_init_context(&mut context) };
        if status != 0 || context.is_null() {
            return Err(GssError::config(
                Stage::Credential,
                format!("could not initialize the Kerberos configuration (krb5 error {status})"),
            ));
        }
        let mut raw = ptr::null_mut();
        status = unsafe { krb5_cc_resolve(context, name.as_ptr(), &mut raw) };
        if status != 0 || raw.is_null() {
            unsafe { krb5_free_context(context) };
            return Err(GssError::config(
                Stage::Credential,
                format!(
                    "the credential cache `{}` is unavailable (krb5 error {status})",
                    name.to_string_lossy()
                ),
            ));
        }
        Ok(Self {
            context,
            raw,
            owned,
        })
    }

    /// Creates a private, empty memory cache and returns its addressable name.
    fn memory() -> Result<(Self, CString), GssError> {
        let name = CString::new(format!(
            "MEMORY:hive_metastore_kerberos_{}_{}",
            std::process::id(),
            KEYTAB_CCACHE_COUNTER.fetch_add(1, Ordering::Relaxed)
        ))
        .expect("the generated ccache name has no NUL");
        let cache = Self::resolve(&name, true)?;
        Ok((cache, name))
    }
}

impl Drop for Ccache {
    fn drop(&mut self) {
        if self.raw.is_null() {
            unsafe { krb5_free_context(self.context) };
            return;
        }
        if self.owned {
            unsafe { krb5_cc_destroy(self.context, self.raw) };
        } else {
            unsafe { krb5_cc_close(self.context, self.raw) };
        }
        unsafe { krb5_free_context(self.context) };
    }
}

/// Verifies that a caller-selected file ccache exists and has a principal.
///
/// The GSSAPI credential acquisition path can fall back to an ambient
/// credential source when the requested cache is empty. Checking the selected
/// cache first, and passing an empty client keytab to the acquisition, makes
/// an explicit `CacheFile` fail closed instead.
fn validate_file_cache(path: &Path) -> Result<(), GssError> {
    let name = path_value(path)?;
    let cache = Ccache::resolve(&name, false)?;
    let mut principal = ptr::null_mut();
    let status = unsafe { krb5_cc_get_principal(cache.context, cache.raw, &mut principal) };
    if status != 0 || principal.is_null() {
        return Err(GssError::config(
            Stage::Credential,
            format!(
                "the credential cache `{}` does not exist or has no principal (krb5 error {status})",
                path.display()
            ),
        ));
    }
    unsafe { krb5_free_principal(cache.context, principal) };
    Ok(())
}

/// The source of an initiator credential.
pub(crate) enum CredentialSource<'a> {
    DefaultCache,
    CacheFile(&'a Path),
    Keytab { path: &'a Path, principal: &'a str },
}

/// An acquired initiator credential.
pub(crate) struct Credential {
    raw: GssCred,
    ccache: Option<Ccache>,
}

impl Credential {
    pub(crate) fn acquire(source: CredentialSource<'_>) -> Result<Self, GssError> {
        match source {
            CredentialSource::DefaultCache => {
                let raw = acquire_credential(None, &[])?;
                Ok(Self { raw, ccache: None })
            }
            CredentialSource::CacheFile(path) => {
                let value = path_value(path)?;
                validate_file_cache(path)?;
                // An explicit cache must be the only source of existing
                // credentials. The empty keytab prevents GSSAPI from obtaining
                // fresh credentials from the ambient client keytab when the
                // selected cache has no usable ticket.
                let empty_keytab =
                    CString::new("FILE:/dev/null").expect("static keytab name has no NUL");
                let raw = acquire_credential(
                    None,
                    &[("ccache", &value), ("client_keytab", &empty_keytab)],
                )?;
                Ok(Self { raw, ccache: None })
            }
            CredentialSource::Keytab { path, principal } => {
                let name = Name::principal(principal)?;
                let value = path_value(path)?;
                // A keytab credential must come from this keytab, not from a
                // possibly stale cache the process already has for the same
                // principal. The private memory cache is owned here and
                // destroyed after the GSS credential is released, including
                // when the acquisition fails part way through.
                let (ccache, ccache_name) = Ccache::memory()?;
                let raw = acquire_credential(
                    Some(&name),
                    &[("client_keytab", &value), ("ccache", &ccache_name)],
                )?;
                Ok(Self {
                    raw,
                    ccache: Some(ccache),
                })
            }
        }
    }
}

fn path_value(path: &Path) -> Result<CString, GssError> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        GssError::config(
            Stage::Credential,
            "a credential path must not contain a NUL byte",
        )
    })
}

fn acquire_credential(
    desired_name: Option<&Name>,
    store: &[(&str, &CString)],
) -> Result<GssCred, GssError> {
    let desired_name = desired_name.map_or(ptr::null_mut(), |name| name.raw);
    let mut minor = 0;
    let mut credential: GssCred = ptr::null_mut();
    let mut time_rec = 0;
    let status = if store.is_empty() {
        unsafe {
            gss_acquire_cred(
                &mut minor,
                desired_name,
                GSS_C_INDEFINITE,
                ptr::null_mut(),
                GSS_C_INITIATE,
                &mut credential,
                ptr::null_mut(),
                &mut time_rec,
            )
        }
    } else {
        let keys: Vec<CString> = store
            .iter()
            .map(|(key, _)| CString::new(*key).expect("credential store keys are static"))
            .collect();
        let mut elements: Vec<GssKeyValueElement> = keys
            .iter()
            .zip(store)
            .map(|(key, (_, value))| GssKeyValueElement {
                key: key.as_ptr(),
                value: value.as_ptr(),
            })
            .collect();
        let store = GssKeyValueSet {
            count: elements.len() as GssUint,
            elements: elements.as_mut_ptr(),
        };
        unsafe {
            gss_acquire_cred_from(
                &mut minor,
                desired_name,
                GSS_C_INDEFINITE,
                ptr::null_mut(),
                GSS_C_INITIATE,
                &store,
                &mut credential,
                ptr::null_mut(),
                &mut time_rec,
            )
        }
    };
    if status != GSS_S_COMPLETE {
        return Err(GssError::new(Stage::Credential, status, minor));
    }
    Ok(credential)
}

impl Drop for Credential {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            let mut minor = 0;
            unsafe {
                gss_release_cred(&mut minor, &mut self.raw);
            }
        }
        // Release order matters: the GSS credential holds a duplicated ccache
        // handle, so the owned cache must be destroyed afterwards.
        self.ccache.take();
    }
}

/// One initiator security context.
pub(crate) struct Context {
    raw: GssCtx,
}

impl Context {
    pub(crate) fn new() -> Self {
        Self {
            raw: ptr::null_mut(),
        }
    }

    /// Advances context establishment by one token exchange.
    ///
    /// Returns the next client token, whether the context is complete, and
    /// the flags the established context actually offers.
    pub(crate) fn step(
        &mut self,
        credential: &Credential,
        target: &Name,
        flags: GssUint,
        input: Option<&[u8]>,
    ) -> Result<(Vec<u8>, bool, GssUint), GssError> {
        let mut input_buffer = input.map(|bytes| GssBufferDesc {
            length: bytes.len(),
            value: bytes.as_ptr().cast_mut().cast(),
        });
        let mut output = OwnedBuffer::empty();
        let mut actual_mech: GssOid = ptr::null_mut();
        let mut ret_flags = 0;
        let mut time_rec = 0;
        let mut minor = 0;
        let status = unsafe {
            gss_init_sec_context(
                &mut minor,
                credential.raw,
                &mut self.raw,
                target.raw,
                ptr::null_mut(),
                flags,
                GSS_C_INDEFINITE,
                ptr::null_mut(),
                input_buffer
                    .as_mut()
                    .map_or(ptr::null_mut(), |buffer| buffer as *mut _),
                &mut actual_mech,
                output.raw_mut(),
                &mut ret_flags,
                &mut time_rec,
            )
        };
        match status {
            GSS_S_COMPLETE => Ok((output.into_vec(), true, ret_flags)),
            GSS_S_CONTINUE_NEEDED => Ok((output.into_vec(), false, ret_flags)),
            _ => Err(GssError::new(Stage::Init, status, minor)),
        }
    }

    pub(crate) fn wrap(&mut self, confidential: bool, message: &[u8]) -> Result<Vec<u8>, GssError> {
        let mut input = GssBufferDesc {
            length: message.len(),
            value: message.as_ptr().cast_mut().cast(),
        };
        let mut output = OwnedBuffer::empty();
        let mut conf_state = 0;
        let mut minor = 0;
        let status = unsafe {
            gss_wrap(
                &mut minor,
                self.raw,
                c_int::from(confidential),
                GSS_C_QOP_DEFAULT,
                &mut input,
                &mut conf_state,
                output.raw_mut(),
            )
        };
        if status != GSS_S_COMPLETE {
            return Err(GssError::new(Stage::Wrap, status, minor));
        }
        if confidential && conf_state == 0 {
            return Err(GssError::config(
                Stage::Wrap,
                "the GSSAPI context did not apply confidentiality protection",
            ));
        }
        Ok(output.into_vec())
    }

    pub(crate) fn unwrap(
        &mut self,
        message: &[u8],
        confidential: bool,
    ) -> Result<Vec<u8>, GssError> {
        let mut input = GssBufferDesc {
            length: message.len(),
            value: message.as_ptr().cast_mut().cast(),
        };
        let mut output = OwnedBuffer::empty();
        let mut conf_state = 0;
        let mut qop_state = 0;
        let mut minor = 0;
        let status = unsafe {
            gss_unwrap(
                &mut minor,
                self.raw,
                &mut input,
                output.raw_mut(),
                &mut conf_state,
                &mut qop_state,
            )
        };
        if status != GSS_S_COMPLETE {
            return Err(GssError::new(Stage::Unwrap, status, minor));
        }
        if confidential && conf_state == 0 {
            return Err(GssError::config(
                Stage::Unwrap,
                "the peer sent an integrity-protected record on a confidentiality-only connection",
            ));
        }
        Ok(output.into_vec())
    }

    /// Returns how much plaintext fits into one protected record of at most
    /// `req_output_size` bytes.
    pub(crate) fn wrap_size_limit(
        &mut self,
        confidential: bool,
        req_output_size: usize,
    ) -> Result<usize, GssError> {
        let req_output_size = req_output_size.min(u32::MAX as usize) as GssUint;
        let mut max_input_size = 0;
        let mut minor = 0;
        let status = unsafe {
            gss_wrap_size_limit(
                &mut minor,
                self.raw,
                c_int::from(confidential),
                GSS_C_QOP_DEFAULT,
                req_output_size,
                &mut max_input_size,
            )
        };
        if status != GSS_S_COMPLETE {
            return Err(GssError::new(Stage::Wrap, status, minor));
        }
        Ok(max_input_size as usize)
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        if self.raw.is_null() {
            return;
        }
        let mut minor = 0;
        unsafe {
            gss_delete_sec_context(&mut minor, &mut self.raw, ptr::null_mut());
        }
    }
}

// A GSSAPI context is not safe for concurrent use, but transferring ownership
// to another thread is safe: `SaslSession` is only used by one task at a time.
unsafe impl Send for Context {}
unsafe impl Send for Credential {}
unsafe impl Send for Name {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_path(stem: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "hive_metastore_kerberos_{stem}_{}_{nanos}",
            std::process::id()
        ))
    }

    fn acquire_error(path: &Path) -> GssError {
        match Credential::acquire(CredentialSource::CacheFile(path)) {
            Ok(_) => panic!("an explicit cache file must not fall back to ambient credentials"),
            Err(error) => error,
        }
    }

    #[test]
    fn a_missing_explicit_cache_is_rejected() {
        let path = unique_path("missing");
        let error = acquire_error(&path);
        assert_eq!(error.auth_kind(), AuthErrorKind::Identity);
    }

    #[test]
    fn an_empty_explicit_cache_is_rejected() {
        let path = unique_path("empty");
        fs::write(&path, b"").expect("create empty ccache file");
        let error = acquire_error(&path);
        fs::remove_file(&path).ok();
        assert_eq!(error.auth_kind(), AuthErrorKind::Identity);
    }

    #[test]
    fn dropping_a_private_ccache_destroys_it() {
        let (cache, name) = Ccache::memory().expect("private memory ccache");
        let principal_name = CString::new("hmrs-test@EXAMPLE.COM").expect("principal");
        let mut principal = ptr::null_mut();
        let status =
            unsafe { krb5_parse_name(cache.context, principal_name.as_ptr(), &mut principal) };
        assert_eq!(status, 0, "parse synthetic principal");
        let status = unsafe { krb5_cc_initialize(cache.context, cache.raw, principal) };
        unsafe { krb5_free_principal(cache.context, principal) };
        assert_eq!(status, 0, "initialize private ccache");
        drop(cache);

        // Resolving the same MEMORY name after Drop creates a new empty cache.
        // If the old cache had survived it would still have this principal.
        let check = Ccache::resolve(&name, false).expect("resolve cache name");
        let mut principal = ptr::null_mut();
        let status = unsafe { krb5_cc_get_principal(check.context, check.raw, &mut principal) };
        assert_ne!(status, 0, "the private ccache survived its owner");
    }

    fn unparse_principal(context: *mut c_void, principal: *mut c_void) -> String {
        let mut name = ptr::null_mut();
        let status = unsafe { krb5_unparse_name(context, principal, &mut name) };
        assert_eq!(status, 0, "unparse principal");
        let value = unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned();
        unsafe { krb5_free_unparsed_name(context, name) };
        value
    }

    #[test]
    fn raw_default_realm_data_round_trips_through_mit_principal_text() {
        let mut context = ptr::null_mut();
        let status = unsafe { krb5_init_context(&mut context) };
        assert_eq!(status, 0, "initialize Kerberos context");

        for realm in [
            "EXAMPLE.COM",
            "EXAMPLE/COM",
            "EXAMPLE@COM",
            "EXAMPLE\\COM",
            "EXAMPLE\tCOM",
            "EXAMPLE\nCOM",
            "EXAMPLE\u{8}COM",
        ] {
            let realm_c = CString::new(realm).expect("realm without NUL");
            let mut structured = ptr::null_mut();
            let status = unsafe {
                krb5_build_principal(
                    context,
                    &mut structured,
                    realm.len() as std::ffi::c_uint,
                    realm_c.as_ptr(),
                    c"hive".as_ptr(),
                    c"host".as_ptr(),
                    ptr::null::<c_char>(),
                )
            };
            assert_eq!(status, 0, "build {realm:?}");
            let expected = unparse_principal(context, structured);
            unsafe { krb5_free_principal(context, structured) };

            let target = format!(
                "hive/host@{}",
                crate::mechanism::escape_principal_realm(realm)
            );
            assert_eq!(target, expected, "encode {realm:?}");

            let target_c = CString::new(target).expect("principal text without NUL");
            let mut parsed = ptr::null_mut();
            let status = unsafe { krb5_parse_name(context, target_c.as_ptr(), &mut parsed) };
            assert_eq!(status, 0, "parse {realm:?}");
            let round_tripped = unparse_principal(context, parsed);
            unsafe { krb5_free_principal(context, parsed) };
            assert_eq!(round_tripped, expected, "round trip {realm:?}");
        }

        unsafe { krb5_free_context(context) };
    }

    #[test]
    fn private_keytab_caches_have_distinct_names() {
        let (first, first_name) = Ccache::memory().expect("first memory ccache");
        let (second, second_name) = Ccache::memory().expect("second memory ccache");
        assert_ne!(first_name, second_name);
        drop(first);
        drop(second);
    }
}
