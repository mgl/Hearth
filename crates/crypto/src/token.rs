//! Upload tokens: the relay limits what each identity uploads without
//! learning which uploads are whose, with the function that Privacy Pass is
//! built on. The tokens are our own, not those of RFC 9578: a random number
//! and half of what the function gives for it.
//!
//! A signed-in client asks for tokens, blinded; the relay counts them against
//! the identity and evaluates them with its key (a verifiable oblivious
//! pseudorandom function, RFC 9497 over ristretto255). Unblinded, they look
//! to the relay like any other it granted: it can only check that they are
//! its own. The client spends them over its anonymous connection.
//!
//! A relay could still recognise a client by granting it tokens under a key
//! of its own. So the client asks for the key over the anonymous connection,
//! where the relay does not know whom it answers, and checks the proof that
//! its tokens were made with that key.

use crate::prims::{random, same};
use crate::{CryptoError, Result};
use clos_proto::Token;
use getrandom::SysRng;
use voprf::{BlindedElement, EvaluationElement, Group, Proof, Ristretto255};
use voprf::{VoprfClient, VoprfServer};

/// The relay's side.
pub struct Issuer(VoprfServer<Ristretto255>);

/// The relay's answer to [`Request::blinded`], element by element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub evaluated: Vec<[u8; 32]>,
    /// That all were evaluated with the issuer's key.
    pub proof: [u8; 64],
}

/// The client's side: tokens asked for, until they are granted.
pub struct Request {
    pending: Vec<([u8; 32], VoprfClient<Ristretto255>)>,
    /// What to send to the relay.
    pub blinded: Vec<[u8; 32]>,
}

impl Issuer {
    pub fn generate() -> Result<Self> {
        VoprfServer::new(&mut SysRng)
            .map(Self)
            .map_err(|_| CryptoError::Internal)
    }

    /// The issuer that `seed` always gives.
    pub fn from_seed(seed: &[u8; 32]) -> Result<Self> {
        VoprfServer::new_from_seed(seed, b"hearth-tokens")
            .map(Self)
            .map_err(|_| CryptoError::Internal)
    }

    pub fn public(&self) -> [u8; 32] {
        Ristretto255::serialize_elem(self.0.get_public_key()).into()
    }

    pub fn grant(&self, blinded: &[[u8; 32]]) -> Result<Grant> {
        let blinded: Vec<_> = blinded
            .iter()
            .map(|b| BlindedElement::deserialize(b))
            .collect::<voprf::Result<_>>()
            .map_err(|_| CryptoError::Malformed)?;
        let done = self
            .0
            .batch_blind_evaluate(&mut SysRng, &blinded)
            .map_err(|_| CryptoError::Internal)?;
        Ok(Grant {
            evaluated: done.messages.iter().map(|m| m.serialize().into()).collect(),
            proof: done.proof.serialize().into(),
        })
    }

    /// Whether we granted `token`; not whether it was spent.
    pub fn granted(&self, token: &Token) -> bool {
        self.0
            .evaluate(&token.nonce)
            .is_ok_and(|out| same(&mac(&out), &token.mac))
    }
}

impl Request {
    pub fn new(count: usize) -> Result<Self> {
        let mut request = Self {
            pending: Vec::with_capacity(count),
            blinded: Vec::with_capacity(count),
        };
        for _ in 0..count {
            let nonce = random();
            let blind =
                VoprfClient::blind(&nonce, &mut SysRng).map_err(|_| CryptoError::Internal)?;
            request.blinded.push(blind.message.serialize().into());
            request.pending.push((nonce, blind.state));
        }
        Ok(request)
    }

    /// The tokens granted, the first ones asked for if there are fewer, once
    /// shown to come from the issuer whose public key is `key`.
    pub fn finish(self, key: &[u8; 32], grant: &Grant) -> Result<Vec<Token>> {
        let key = Ristretto255::deserialize_elem(key).map_err(|_| CryptoError::BadKey)?;
        let proof = Proof::deserialize(&grant.proof).map_err(|_| CryptoError::Malformed)?;
        let evaluated: Vec<_> = grant
            .evaluated
            .iter()
            .map(|e| EvaluationElement::deserialize(e))
            .collect::<voprf::Result<_>>()
            .map_err(|_| CryptoError::Malformed)?;
        let (nonces, clients): (Vec<_>, Vec<_>) =
            self.pending.into_iter().take(evaluated.len()).unzip();
        VoprfClient::batch_finalize(&nonces, &clients, &evaluated, &proof, key)
            .map_err(|_| CryptoError::BadSignature)?
            .zip(&nonces)
            .map(|(out, &nonce)| {
                let out = out.map_err(|_| CryptoError::Internal)?;
                Ok(Token {
                    nonce,
                    mac: mac(&out),
                })
            })
            .collect()
    }
}

/// Half of the function's output is enough for a 128-bit security level.
fn mac(output: &[u8]) -> [u8; 32] {
    *output.first_chunk().expect("a SHA-512 hash")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_worth_something_to_its_issuer_only() {
        let (issuer, other) = (Issuer::generate().unwrap(), Issuer::generate().unwrap());
        let request = Request::new(3).unwrap();
        let blinded = request.blinded.clone();
        let grant = issuer.grant(&blinded).unwrap();
        let tokens = request.finish(&issuer.public(), &grant).unwrap();
        assert_eq!(tokens.len(), 3);
        for t in &tokens {
            assert!(issuer.granted(t) && !other.granted(t));
            assert!(!blinded.contains(&t.nonce), "the relay sees it unblinded");
            let mut forged = t.clone();
            forged.nonce[0] ^= 1;
            assert!(!issuer.granted(&forged));
        }
    }

    #[test]
    fn a_seed_always_gives_the_same_issuer() {
        let seed = random();
        let [a, b] = [(); 2].map(|_| Issuer::from_seed(&seed).unwrap());
        assert_eq!(a.public(), b.public());
        let other = Issuer::from_seed(&random()).unwrap();
        assert_ne!(a.public(), other.public());
    }

    #[test]
    fn fewer_tokens_than_asked_for_are_still_good() {
        let issuer = Issuer::generate().unwrap();
        let request = Request::new(3).unwrap();
        let grant = issuer.grant(&request.blinded[..2]).unwrap();
        let tokens = request.finish(&issuer.public(), &grant).unwrap();
        assert_eq!(tokens.len(), 2);
        assert!(tokens.iter().all(|t| issuer.granted(t)));
    }

    #[test]
    fn a_relay_cannot_mark_a_client_with_a_key_of_its_own() {
        let (shown, used) = (Issuer::generate().unwrap(), Issuer::generate().unwrap());
        let request = Request::new(2).unwrap();
        let grant = used.grant(&request.blinded).unwrap();
        let refused = request.finish(&shown.public(), &grant);
        assert_eq!(refused, Err(CryptoError::BadSignature));
    }

    #[test]
    fn nonsense_is_refused() {
        let issuer = Issuer::generate().unwrap();
        let refused = issuer.grant(&[[0xff; 32]]);
        assert_eq!(refused, Err(CryptoError::Malformed));
        let grant = Grant {
            evaluated: vec![[0xff; 32]],
            proof: [0; 64],
        };
        for (key, why) in [
            ([0xff; 32], CryptoError::BadKey),
            (issuer.public(), CryptoError::Malformed),
        ] {
            let request = Request::new(1).unwrap();
            assert_eq!(request.finish(&key, &grant), Err(why));
        }
        // more than asked for
        let more = Request::new(2).unwrap();
        let grant = issuer.grant(&more.blinded).unwrap();
        let request = Request::new(1).unwrap();
        assert!(request.finish(&issuer.public(), &grant).is_err());
    }
}
