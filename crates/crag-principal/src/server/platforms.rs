//! What each platform's tokens say, and which link of a chain that makes. The
//! claims are those of the platform's own documentation, which each entry
//! names.

use crate::{Kind, Method};
use serde::Deserialize;

/// The names an organisation's settings use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Preset {
    GithubActions,
    GitlabCi,
    Kubernetes,
    GoogleCloud,
    Circleci,
    Buildkite,
    Spiffe,
    Aws,
    /// Any other OpenID Connect issuer; the settings say what its subject is.
    Custom,
}

#[derive(Debug)]
pub(crate) struct Platform {
    pub method: Method,
    /// The issuer, where everyone has the same one.
    pub issuer: Option<&'static str>,
    /// Claims that name whose token it is. An issuer that serves everyone
    /// signs tokens for anyone who asks, so the settings must require one of
    /// these. Empty where the issuer serves one organisation.
    pub owners: &'static [&'static str],
    /// Whether a job or a program gets a new token each time it asks. Where
    /// the platform hands out the same one again, it must be taken again.
    pub single_use: bool,
    pub links: &'static [Map],
}

/// How one link is made. A claim is a name, or a JSON pointer (RFC 6901) when
/// it starts with `/`.
#[derive(Debug)]
pub(crate) struct Map {
    pub kind: Kind,
    /// The first of these the token has.
    pub subject: &'static [&'static str],
    /// The attribute's name and its claim. Of two claims for one name, the
    /// first the token has.
    pub attributes: &'static [(&'static str, &'static str)],
}

pub(crate) const PRESETS: [Preset; 9] = [
    Preset::GithubActions,
    Preset::GitlabCi,
    Preset::Kubernetes,
    Preset::GoogleCloud,
    Preset::Circleci,
    Preset::Buildkite,
    Preset::Spiffe,
    Preset::Aws,
    Preset::Custom,
];

impl Preset {
    pub fn platform(self) -> &'static Platform {
        match self {
            Preset::GithubActions => &GITHUB_ACTIONS,
            Preset::GitlabCi => &GITLAB_CI,
            Preset::Kubernetes => &KUBERNETES,
            Preset::GoogleCloud => &GOOGLE_CLOUD,
            Preset::Circleci => &CIRCLECI,
            Preset::Buildkite => &BUILDKITE,
            Preset::Spiffe => &SPIFFE,
            Preset::Aws => &AWS,
            Preset::Custom => &CUSTOM,
        }
    }
}

/// <https://docs.github.com/en/actions/reference/security/oidc>
///
/// `sub` is not an owner: an organisation chooses what is in its own, and can
/// make it the name of a workflow that belongs to someone else.
const GITHUB_ACTIONS: Platform = Platform {
    method: Method::Oidc,
    issuer: Some("https://token.actions.githubusercontent.com"),
    owners: &[
        "repository_owner_id",
        "repository_owner",
        "repository_id",
        "repository",
        "enterprise_id",
        "enterprise",
    ],
    single_use: true,
    links: &[
        Map {
            kind: Kind::Organisation,
            subject: &["repository_owner"],
            attributes: &[("id", "repository_owner_id"), ("enterprise", "enterprise")],
        },
        Map {
            kind: Kind::Repository,
            subject: &["repository"],
            attributes: &[
                ("id", "repository_id"),
                ("visibility", "repository_visibility"),
            ],
        },
        Map {
            kind: Kind::CiJob,
            subject: &["run_id"],
            attributes: &[
                ("run_attempt", "run_attempt"),
                ("check_run_id", "check_run_id"),
                ("workflow_ref", "workflow_ref"),
                ("job_workflow_ref", "job_workflow_ref"),
                ("event_name", "event_name"),
                ("ref", "ref"),
                ("sha", "sha"),
                ("environment", "environment"),
                ("actor", "actor"),
                ("actor_id", "actor_id"),
                ("runner_environment", "runner_environment"),
            ],
        },
    ],
};

/// <https://docs.gitlab.com/ci/secrets/id_token_authentication/>
///
/// A job gets its token once, in a variable, and it lasts as long as the job
/// may run. In a merge request from a fork, `project_path` is the fork.
const GITLAB_CI: Platform = Platform {
    method: Method::Oidc,
    issuer: Some("https://gitlab.com"),
    owners: &[
        "namespace_id",
        "namespace_path",
        "project_id",
        "project_path",
    ],
    single_use: true,
    links: &[
        Map {
            kind: Kind::Organisation,
            subject: &["namespace_path"],
            attributes: &[("id", "namespace_id")],
        },
        Map {
            kind: Kind::Repository,
            subject: &["project_path"],
            attributes: &[("id", "project_id"), ("visibility", "project_visibility")],
        },
        Map {
            kind: Kind::CiJob,
            subject: &["job_id"],
            attributes: &[
                ("pipeline_id", "pipeline_id"),
                ("pipeline_source", "pipeline_source"),
                ("ci_config_ref_uri", "ci_config_ref_uri"),
                ("ref", "ref_path"),
                ("ref", "ref"),
                ("ref_protected", "ref_protected"),
                ("sha", "sha"),
                ("environment", "environment"),
                ("user_login", "user_login"),
                ("user_id", "user_id"),
                ("runner_environment", "runner_environment"),
            ],
        },
    ],
};

/// <https://kubernetes.io/docs/reference/access-authn-authz/service-accounts-admin/>
///
/// A pod reads its token from a file that is replaced before it expires.
const KUBERNETES: Platform = Platform {
    method: Method::Oidc,
    issuer: None,
    owners: &[],
    single_use: false,
    links: &[Map {
        kind: Kind::Workload,
        subject: &["sub"],
        attributes: &[
            ("namespace", "/kubernetes.io/namespace"),
            ("service_account_uid", "/kubernetes.io/serviceaccount/uid"),
            ("pod", "/kubernetes.io/pod/name"),
            ("pod_uid", "/kubernetes.io/pod/uid"),
            ("node", "/kubernetes.io/node/name"),
        ],
    }],
};

/// <https://cloud.google.com/compute/docs/instances/verifying-instance-identity>
///
/// The subject is the service account's number, which is never given to
/// another. The project and the instance are there when the token was asked
/// for with `format=full`. The metadata server may give one token to every
/// program on the machine.
const GOOGLE_CLOUD: Platform = Platform {
    method: Method::Oidc,
    issuer: Some("https://accounts.google.com"),
    owners: &[
        "sub",
        "email",
        "/google/compute_engine/project_id",
        "/google/compute_engine/project_number",
    ],
    single_use: false,
    links: &[Map {
        kind: Kind::Workload,
        subject: &["sub"],
        attributes: &[
            ("email", "email"),
            ("project_id", "/google/compute_engine/project_id"),
            ("zone", "/google/compute_engine/zone"),
            ("instance_id", "/google/compute_engine/instance_id"),
            ("instance_name", "/google/compute_engine/instance_name"),
        ],
    }],
};

/// <https://circleci.com/docs/guides/permissions-authentication/openid-connect-tokens/>
///
/// Each organisation has its own issuer. The repository has one claim in the
/// first two versions of the token and another in the last two. A job asks for
/// a token for this server with `circleci run oidc get`, a new one each time;
/// the ones it is given in variables are for the organisation itself.
const CIRCLECI: Platform = Platform {
    method: Method::Oidc,
    issuer: None,
    owners: &[],
    single_use: true,
    links: &[
        Map {
            kind: Kind::Organisation,
            subject: &["oidc.circleci.com/org-id"],
            attributes: &[],
        },
        Map {
            kind: Kind::Repository,
            subject: &[
                "oidc.circleci.com/checkout-source",
                "oidc.circleci.com/vcs-origin",
                "oidc.circleci.com/project-id",
            ],
            attributes: &[("id", "oidc.circleci.com/project-id")],
        },
        Map {
            kind: Kind::CiJob,
            subject: &["oidc.circleci.com/job-id"],
            attributes: &[
                ("workflow_id", "oidc.circleci.com/workflow-id"),
                ("ref", "oidc.circleci.com/checkout-ref"),
                ("ref", "oidc.circleci.com/vcs-ref"),
                ("config_source", "oidc.circleci.com/config-source"),
                ("config_ref", "oidc.circleci.com/config-ref"),
                ("ssh_rerun", "oidc.circleci.com/ssh-rerun"),
                ("sub", "sub"),
            ],
        },
    ],
};

/// <https://buildkite.com/docs/agent/cli/reference/oidc>
///
/// A token names a pipeline and no repository. `sub` is not an owner: whoever
/// asks for the token can make it the value of another claim.
const BUILDKITE: Platform = Platform {
    method: Method::Oidc,
    issuer: Some("https://agent.buildkite.com"),
    owners: &["organization_id", "organization_slug", "pipeline_id"],
    single_use: true,
    links: &[
        Map {
            kind: Kind::Organisation,
            subject: &["organization_slug"],
            attributes: &[("id", "organization_id")],
        },
        Map {
            kind: Kind::CiJob,
            subject: &["job_id"],
            attributes: &[
                ("pipeline", "pipeline_slug"),
                ("pipeline_id", "pipeline_id"),
                ("build_number", "build_number"),
                ("build_source", "build_source"),
                ("branch", "build_branch"),
                ("tag", "build_tag"),
                ("sha", "build_commit"),
                ("step_key", "step_key"),
                ("agent_id", "agent_id"),
                ("runner_environment", "runner_environment"),
            ],
        },
    ],
};

/// <https://github.com/spiffe/spiffe/blob/main/standards/JWT-SVID.md>, and the
/// X.509-SVID beside it, which has the same name and the same bundle.
///
/// The issuer is the trust domain in `sub`. The program that hands out SPIFFE
/// identities on a machine may give the same token again.
const SPIFFE: Platform = Platform {
    method: Method::JwtSvid,
    issuer: None,
    owners: &[],
    single_use: false,
    links: &[Map {
        kind: Kind::Workload,
        subject: &["sub"],
        attributes: &[],
    }],
};

/// <https://docs.aws.amazon.com/STS/latest/APIReference/API_GetCallerIdentity.html>
///
/// Not a token: the claims are AWS's answer, taken apart in `aws.rs`. The
/// session is a name that whoever assumed the role chose. An IAM user is a
/// workload too, because AWS does not say whether a person or a program has its
/// keys.
const AWS: Platform = Platform {
    method: Method::AwsSts,
    issuer: Some("https://sts.amazonaws.com"),
    owners: &["account", "arn"],
    single_use: true,
    links: &[
        Map {
            kind: Kind::Organisation,
            subject: &["account"],
            attributes: &[("partition", "partition")],
        },
        Map {
            kind: Kind::Workload,
            subject: &["principal"],
            attributes: &[("session", "session"), ("user_id", "user_id")],
        },
    ],
};

const CUSTOM: Platform = Platform {
    method: Method::Oidc,
    issuer: None,
    owners: &[],
    single_use: true,
    links: &[],
};
