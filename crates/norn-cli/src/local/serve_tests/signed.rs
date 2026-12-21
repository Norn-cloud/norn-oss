use super::{
    HOST_AUDIENCE, HostTokens, HttpResponse, ISSUER, JwksServer, LocalCell, PackInput, Q_DEV,
    ServeAuth, ServeState, TempWorkspace, TestHostIssuer, boot_durable_cell, boot_err,
    dispatch_serve, jwt_claims, make_request, prepare_data_dir, spawn_jwks_server,
};
use serde_json::{Value, json};

pub(super) type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(super) struct SignedCell {
    issuer: TestHostIssuer,
    _keys: JwksServer,
    state: ServeState,
    cell: LocalCell,
}

impl SignedCell {
    pub(super) fn open(scratch: &TempWorkspace, source: Option<&str>) -> Test<Self> {
        let issuer = TestHostIssuer::from_seed([8_u8; 32], "signed-cell");
        let keys = spawn_jwks_server(issuer.jwks_json())?;
        let host = HostTokens::new(keys.url.clone(), ISSUER.into(), HOST_AUDIENCE.into())?
            .with_environment_scope();
        let state = ServeState::new(
            ServeAuth {
                token: None,
                host: Some(host),
            },
            "127.0.0.1:1".parse()?,
        );
        let db = prepare_data_dir(&scratch.path().join("data"))?;
        let pack = if let Some(source) = source {
            Some(PackInput::Source(scratch.write("model.ts", source)?))
        } else {
            None
        };
        let cell = boot_durable_cell(
            ("org_demo", "dev"),
            None,
            &db,
            &["foundation".into()],
            pack.as_ref(),
            None,
        )
        .map_err(boot_err)?;
        Ok(Self {
            issuer,
            _keys: keys,
            state,
            cell,
        })
    }

    pub(super) fn send(
        &self,
        user: &str,
        roles: &[&str],
        path: &str,
        scope: &str,
        body: &str,
    ) -> Test<HttpResponse> {
        let mut claims = jwt_claims(ISSUER, HOST_AUDIENCE, "org_demo", Some("dev"), 240);
        let (role, domains) = match roles {
            ["owner", rest @ ..] => ("owner", rest),
            _ => ("member", roles),
        };
        *claims.pointer_mut("/norn/role").ok_or("no role")? = json!(role);
        *claims
            .pointer_mut("/norn/domainRoles")
            .ok_or("no domain roles")? = json!(domains);
        *claims.get_mut("sub").ok_or("no subject")? = json!(user);
        let auth = format!("Bearer {}", self.issuer.sign_jwt(&claims));
        let verb = if body.is_empty() { "GET" } else { "POST" };
        let request = make_request(verb, path, scope, &[("authorization", &auth)], body);
        Ok(dispatch_serve(&self.cell, &self.state, &request))
    }

    pub(super) fn call(
        &self,
        user: &str,
        roles: &[&str],
        path: &str,
        body: &str,
        status: u16,
    ) -> Test<Value> {
        let response = self.send(user, roles, path, Q_DEV, body)?;
        assert_eq!(response.status, status, "{user} {path}: {}", response.body);
        Ok(serde_json::from_str(&response.body)?)
    }
}
