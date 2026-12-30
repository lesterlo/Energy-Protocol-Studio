//! Read-only loopback fixture. All credentials and values are synthetic.
use async_snmp::{
    Agent, AuthProtocol, AuthoritativeEngine, BoxFuture, GetNextResult, GetResult, HandlerResult,
    ListenerSource, MibHandler, Oid, PrivProtocol, RequestContext, RunningAgent, SecurityLevel,
    SecurityModel, UsmConfig, UsmUserEntry, Value, VarBind, oid,
};
use std::{convert::Infallible, sync::Arc};

struct Meter(std::time::Instant);

impl Meter {
    fn objects(&self, ctx: &RequestContext) -> impl Iterator<Item = VarBind> {
        let system = [
            VarBind::new(
                oid!(1, 3, 6, 1, 2, 1, 1, 1, 0),
                Value::OctetString("Synthetic SNMP meter".into()),
            ),
            VarBind::new(
                oid!(1, 3, 6, 1, 2, 1, 1, 3, 0),
                Value::TimeTicks((self.0.elapsed().as_millis() / 10) as u32),
            ),
            VarBind::new(
                oid!(1, 3, 6, 1, 2, 1, 1, 5, 0),
                Value::OctetString("example-meter".into()),
            ),
        ];
        let prefix = oid!(1, 3, 6, 1, 4, 1, 32473, 1);
        let readings = [
            Value::Gauge32(2305),
            Value::Gauge32(525),
            Value::Integer(1186),
            Value::Gauge32(5000),
            Value::Integer(980),
            Value::Counter64(u64::MAX - 1),
        ];
        // A second subtree exposes how the simulator received this request.
        let diagnostics = [
            Value::Integer(ctx.security_level().to_flags().into()),
            Value::OctetString(vec![0, 255, 128, 0].into()),
            Value::OctetString(ctx.context_name().clone()),
        ];
        system.into_iter().chain(
            readings
                .into_iter()
                .enumerate()
                .map(|(index, value)| (1, index, value))
                .chain(
                    diagnostics
                        .into_iter()
                        .enumerate()
                        .map(|(index, value)| (2, index, value)),
                )
                .map(move |(group, index, value)| {
                    VarBind::new(prefix.child(group).child(index as u32 + 1).child(0), value)
                }),
        )
    }
}

impl MibHandler for Meter {
    fn get<'a>(
        &'a self,
        ctx: &'a RequestContext,
        oid: &'a Oid,
    ) -> BoxFuture<'a, HandlerResult<GetResult>> {
        Box::pin(async move {
            Ok(self
                .objects(ctx)
                .find(|binding| binding.oid == *oid)
                .map_or(GetResult::NoSuchObject, |binding| {
                    GetResult::Value(binding.value)
                }))
        })
    }

    fn get_next<'a>(
        &'a self,
        ctx: &'a RequestContext,
        prefix: &'a Oid,
        after: &'a Oid,
        before: Option<&'a Oid>,
    ) -> BoxFuture<'a, HandlerResult<GetNextResult>> {
        Box::pin(async move {
            let next = self.objects(ctx).find(|vb| {
                vb.oid.starts_with(prefix)
                    && vb.oid > *after
                    && before.is_none_or(|end| vb.oid < *end)
            });
            Ok(next.map_or(GetNextResult::EndOfMibView, GetNextResult::Value))
        })
    }
}

pub async fn spawn(port: u16) -> Result<RunningAgent, Box<dyn std::error::Error>> {
    // A new synthetic engine identity on each startup avoids reuse of USM clocks.
    let mut id = vec![0x80, 0, 0x7e, 0xd9, 5];
    id.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    let keys = UsmConfig::new("reader")
        .auth_priv(
            AuthProtocol::Sha256,
            b"example-auth",
            PrivProtocol::Aes128,
            b"example-priv",
        )?
        .provision_localized_keys(id.clone())?;
    let engine = AuthoritativeEngine::install(id, |_| Ok::<(), Infallible>(()))?;
    let meter = Arc::new(Meter(std::time::Instant::now()));
    let agent = Agent::builder()
        .listener(ListenerSource::udp(format!("127.0.0.1:{port}")))
        .authoritative_engine(engine)
        .community("public")
        .usm_user(UsmUserEntry::localized("reader", keys))
        .command_context("lab")
        .vacm(|v| {
            v.group("public", SecurityModel::V2c, "local")
                .group("reader", SecurityModel::Usm, "local")
                .access(
                    "local",
                    SecurityModel::V2c,
                    SecurityLevel::NoAuthNoPriv,
                    |a| a.read_view("samples"),
                )
                .access(
                    "local",
                    SecurityModel::Usm,
                    SecurityLevel::NoAuthNoPriv,
                    |a| a.context_match_prefix().read_view("samples"),
                )
                .view("samples", |v| v.include(oid!(1, 3, 6, 1)))
        })
        .read_handler(oid!(1, 3, 6, 1, 2, 1, 1), meter.clone())
        .read_handler(oid!(1, 3, 6, 1, 4, 1, 32473, 1), meter)
        .spawn()
        .await?;
    Ok(agent)
}
