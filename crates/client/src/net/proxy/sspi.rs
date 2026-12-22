//! Signing in to a proxy as the Windows user (SSPI), without a password:
//! Kerberos when the domain knows the proxy, else NTLM.

use anyhow::{Result, bail};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::SEC_I_CONTINUE_NEEDED;
use windows_sys::Win32::Security::Authentication::Identity::*;
use windows_sys::Win32::Security::Credentials::SecHandle;

pub struct Session {
    credentials: SecHandle,
    context: Option<SecHandle>,
    /// The proxy's name in the domain, `HTTP/host`.
    target: Vec<u16>,
}

impl Session {
    /// `package` is `Negotiate` or `NTLM`.
    pub fn new(package: &str, host: &str) -> Result<Self> {
        let package = wide(package);
        let mut credentials = SecHandle::default();
        let mut expiry = 0;
        // SAFETY: the strings end with a zero and outlive the call, as do the
        // two places it writes to; null means the current user.
        let status = unsafe {
            AcquireCredentialsHandleW(
                null(),
                package.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                null(),
                null(),
                None,
                null(),
                &mut credentials,
                &mut expiry,
            )
        };
        if status < 0 {
            bail!("sspi: no credentials ({status:#x})");
        }
        Ok(Self {
            credentials,
            context: None,
            target: wide(&format!("HTTP/{host}")),
        })
    }

    /// The next message to the proxy, after its `challenge` if it sent one.
    /// May ask the domain controller: not for an async task.
    pub fn next(&mut self, challenge: Option<&[u8]>) -> Result<Vec<u8>> {
        let mut challenge = challenge.map(<[u8]>::to_vec);
        let mut input = challenge.as_mut().map(|c| SecBuffer {
            cbBuffer: c.len() as u32,
            BufferType: SECBUFFER_TOKEN,
            pvBuffer: c.as_mut_ptr().cast(),
        });
        let input = input.as_mut().map(|b| SecBufferDesc {
            ulVersion: SECBUFFER_VERSION,
            cBuffers: 1,
            pBuffers: b,
        });
        let mut token = SecBuffer {
            cbBuffer: 0,
            BufferType: SECBUFFER_TOKEN,
            pvBuffer: null_mut(),
        };
        let mut output = SecBufferDesc {
            ulVersion: SECBUFFER_VERSION,
            cBuffers: 1,
            pBuffers: &mut token,
        };
        let mut context = self.context.unwrap_or_default();
        let (mut attributes, mut expiry) = (0, 0);
        // SAFETY: every pointer is to a local or to `self`, alive during the
        // call; the buffer descriptions give the lengths of what they point
        // to. The context is null on the first call only, as documented.
        let status = unsafe {
            InitializeSecurityContextW(
                &self.credentials,
                self.context.as_ref().map_or(null(), |c| c),
                self.target.as_ptr(),
                ISC_REQ_CONNECTION | ISC_REQ_ALLOCATE_MEMORY,
                0,
                SECURITY_NATIVE_DREP,
                input.as_ref().map_or(null(), |i| i),
                0,
                &mut context,
                &mut output,
                &mut attributes,
                &mut expiry,
            )
        };
        if status >= 0 {
            self.context = Some(context);
        }
        let mut message = Vec::new();
        if !token.pvBuffer.is_null() {
            // SAFETY: SSPI allocated `cbBuffer` bytes there, ours to free once
            unsafe {
                message.extend_from_slice(std::slice::from_raw_parts(
                    token.pvBuffer.cast::<u8>(),
                    token.cbBuffer as usize,
                ));
                FreeContextBuffer(token.pvBuffer);
            }
        }
        if status != 0 && status != SEC_I_CONTINUE_NEEDED {
            bail!("sspi: cannot sign in ({status:#x})");
        }
        if message.is_empty() {
            bail!("sspi: nothing to answer");
        }
        Ok(message)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: both handles came from SSPI and are freed only here
        unsafe {
            if let Some(c) = &self.context {
                DeleteSecurityContext(c);
            }
            FreeCredentialsHandle(&self.credentials);
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_a_challenge_as_the_current_user() {
        let mut s = Session::new("NTLM", "proxy.example").unwrap();
        assert!(s.next(None).unwrap().starts_with(b"NTLMSSP\0\x01"));
        let challenge = super::super::ntlm::tests::challenge(&[0; 4]);
        let m = s.next(Some(&challenge)).unwrap();
        assert!(m.starts_with(b"NTLMSSP\0\x03"));

        let mut s = Session::new("Negotiate", "proxy.example").unwrap();
        assert!(!s.next(None).unwrap().is_empty());
        assert!(s.next(Some(b"nonsense")).is_err());
        assert!(Session::new("No such package", "proxy.example").is_err());
    }
}
