//! Checking an AWS identity: AWS is asked who signed the proof.

use super::{at, since_1970, token, Error, Organisation, Verified, Verifier};
use crate::{aws, evidence_digest, AwsLogin, Method};
use crag_aws::sts::{self, CallerIdentity};
use crag_aws::Transport;
use serde_json::{Map, Value};
use std::time::SystemTime;

impl Verifier {
    /// Checks a proof of an AWS identity, and uses up the challenge.
    ///
    /// It sends the proof to AWS through `aws`, for which [`crag_aws::Http`]
    /// is the real one: HTTPS, no redirects, and 30 seconds at most. So it
    /// blocks, and an async server calls it where blocking is allowed. Only a
    /// request `crag-aws` has checked is sent, and only to an endpoint of STS.
    ///
    /// A role's session gives the account and the role as links, and an IAM
    /// user the account and the user. The root user and federated users are
    /// refused.
    pub fn verify_aws(
        &self,
        organisation: &Organisation,
        login: &AwsLogin,
        aws: &dyn Transport,
        now: SystemTime,
    ) -> Result<Verified, Error> {
        let trusted = organisation.aws()?;
        if login.url.len() > token::MAX_TOKEN {
            return Err(Error::Malformed("it is longer than 16 KiB"));
        }
        let seconds = since_1970(now);
        let answered = self.challenges.check(&login.challenge, seconds)?;
        let proof = login.request(&self.audience);
        let bind = aws::bind(&self.audience, &login.challenge);
        sts::check_caller_identity(&proof, &bind, now)?;
        let answer = aws.send(&proof)?;
        if answer.status >= 500 {
            return Err(Error::Aws(format!("STS answered {}", answer.status)));
        }
        let caller = sts::read_caller_identity(&answer)?;
        let claims = claims(&caller).ok_or_else(|| {
            Error::AwsProof("it is by neither a role's session nor an IAM user".into())
        })?;
        trusted.check_required(&claims)?;
        // The other partitions, such as China's, are other AWSs. An account's
        // number says whose it is in one of them.
        if claims["partition"] != "aws" && !trusted.requires("partition") {
            return Err(Error::Claim("partition".into()));
        }
        let digest = evidence_digest(login.url.as_bytes());
        let chain = trusted.chain(&claims, Method::AwsSts, digest)?;
        self.challenges.use_up(answered, seconds)?;
        Ok(Verified {
            chain,
            expires_at: at(seconds + trusted.longest_lifetime),
        })
    }
}

impl From<crag_aws::Error> for Error {
    fn from(error: crag_aws::Error) -> Error {
        match error {
            crag_aws::Error::Proof(why) => Error::AwsProof(why),
            other => Error::Aws(other.to_string()),
        }
    }
}

/// What AWS says, by the names the settings and the links use. `None` for an
/// identity that is neither a role's session nor an IAM user.
///
/// The forms of the ARNs are those of
/// <https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_identifiers.html>.
fn claims(caller: &CallerIdentity) -> Option<Map<String, Value>> {
    let arn = caller.arn.as_str();
    let parts: Vec<&str> = arn.splitn(6, ':').collect();
    let ["arn", partition, service, "", account, resource] = parts[..] else {
        return None;
    };
    if account != caller.account {
        return None;
    }
    let mut claims = Map::new();
    let mut put = |name: &str, value: &str| claims.insert(name.into(), value.into());
    match (service, resource.split_once('/')?) {
        // The role's path is not in it, and neither part can have a slash.
        ("sts", ("assumed-role", session)) => {
            let (role, session) = session.split_once('/')?;
            if session.contains('/') {
                return None;
            }
            put("role", role);
            put("session", session);
            put("principal", arn.strip_suffix(session)?.strip_suffix('/')?);
        }
        // A user's name has its path.
        ("iam", ("user", user)) => {
            put("user", user);
            put("principal", arn);
        }
        _ => return None,
    }
    put("partition", partition);
    put("account", account);
    put("arn", arn);
    put("user_id", &caller.user_id);
    Some(claims)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(arn: &str) -> Option<Map<String, Value>> {
        claims(&CallerIdentity {
            account: "123456789012".into(),
            arn: arn.into(),
            user_id: "AIDACKCEVSQ6C2EXAMPLE".into(),
        })
    }

    #[test]
    fn the_arn_of_each_identity_is_taken_apart() {
        const STS: &str = "arn:aws:sts::123456789012:assumed-role";
        for (role, session) in [
            ("my-role-name", "my-role-session-name"),
            // An EC2 instance without a role of its own.
            ("aws:ec2-instance", "i-0123456789abcdef0"),
            ("AWSReservedSSO_Dev_0123456789abcdef", "alice@example.com"),
        ] {
            let claims = read(&format!("{STS}/{role}/{session}")).unwrap();
            assert_eq!(claims["role"], role);
            assert_eq!(claims["session"], session);
            assert_eq!(claims["principal"], format!("{STS}/{role}"));
            assert_eq!(claims["account"], "123456789012");
            assert_eq!(claims["partition"], "aws");
        }
        let jane = "arn:aws-cn:iam::123456789012:user/division_abc/subdivision_xyz/Jane";
        let claims = read(jane).unwrap();
        assert_eq!(claims["user"], "division_abc/subdivision_xyz/Jane");
        assert_eq!(claims["principal"], jane);
        assert_eq!(claims["partition"], "aws-cn");
        assert!(!claims.contains_key("role"));
    }

    #[test]
    fn any_other_identity_is_none() {
        for arn in [
            "arn:aws:iam::123456789012:root",
            "arn:aws:sts::123456789012:federated-user/my-federated-user-name",
            "arn:aws:sts::123456789012:assumed-role/role",
            "arn:aws:sts::123456789012:assumed-role/path/role/session",
            "arn:aws:iam::123456789012:assumed-role/role/session",
            "arn:aws:sts::123456789012:user/Alice",
            "arn:aws:iam::210987654321:user/Alice",
            "arn:aws:iam:eu-west-1:123456789012:user/Alice",
            "arn:aws:iam::123456789012",
            "user/Alice",
            "",
        ] {
            assert_eq!(read(arn), None, "{arn}");
        }
    }
}
