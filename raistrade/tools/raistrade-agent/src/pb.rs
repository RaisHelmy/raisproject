//! moomoo OpenD protobuf types, generated at build time from proto/ (futu-api 10.11.7108, Apache-2.0).
#![allow(clippy::all, dead_code, non_camel_case_types)]

macro_rules! pb { ($($m:ident),*) => { $(pub mod $m { include!(concat!(env!("OUT_DIR"), "/", stringify!($m), ".rs")); })* }; }
pb!(common, init_connect, keep_alive, get_global_state, qot_common, qot_get_security_snapshot, trd_common, trd_get_acc_list, trd_sub_acc_push,
    trd_get_funds, trd_get_position_list, trd_get_order_list, trd_get_history_order_list, trd_place_order, trd_modify_order, trd_update_order, trd_update_order_fill, trd_unlock_trade, qot_sub, qot_get_kl);

/// Protocol ids used by this agent.
pub mod id {
    pub const INIT_CONNECT: u32 = 1001;
    pub const GET_GLOBAL_STATE: u32 = 1002;
    pub const KEEP_ALIVE: u32 = 1004;
    pub const TRD_GET_ACC_LIST: u32 = 2001;
    pub const TRD_UNLOCK_TRADE: u32 = 2005;
    pub const TRD_SUB_ACC_PUSH: u32 = 2008;
    pub const TRD_GET_FUNDS: u32 = 2101;
    pub const TRD_GET_POSITION_LIST: u32 = 2102;
    pub const TRD_GET_ORDER_LIST: u32 = 2201;
    pub const TRD_GET_HISTORY_ORDER_LIST: u32 = 2221;
    pub const TRD_PLACE_ORDER: u32 = 2202;
    pub const TRD_MODIFY_ORDER: u32 = 2205;
    pub const TRD_UPDATE_ORDER: u32 = 2208;
    pub const TRD_UPDATE_ORDER_FILL: u32 = 2218;
    pub const QOT_GET_SECURITY_SNAPSHOT: u32 = 3203;
    pub const QOT_SUB: u32 = 3001;
    pub const QOT_GET_KL: u32 = 3006;
    /// Order-changing protocols: refused on the read path; only the gate (via its capability) can send them.
    pub const ORDER_PROTOS: [u32; 2] = [TRD_PLACE_ORDER, TRD_MODIFY_ORDER];
    /// Protocols the read path refuses: orders and the real-trading unlock.
    pub const GATED_PROTOS: [u32; 3] = [TRD_PLACE_ORDER, TRD_MODIFY_ORDER, TRD_UNLOCK_TRADE];
}

/// TrdEnv_Simulate (paper).
pub const TRD_ENV_SIMULATE: i32 = 0;

/// Every OpenD response shares retType/retMsg/errCode/s2c.
pub trait Rsp: prost::Message + Default {
    type S2c: Default;
    fn into_parts(self) -> (i32, Option<String>, Option<Self::S2c>);
}
macro_rules! rsp { ($($m:ident),*) => { $(impl Rsp for $m::Response { type S2c = $m::S2c; fn into_parts(self) -> (i32, Option<String>, Option<$m::S2c>) { (self.ret_type, self.ret_msg, self.s2c) } })* }; }
rsp!(init_connect, keep_alive, get_global_state, qot_get_security_snapshot, trd_get_acc_list, trd_sub_acc_push, trd_get_funds, trd_get_position_list,
    trd_get_order_list, trd_get_history_order_list, trd_place_order, trd_modify_order, trd_update_order, trd_update_order_fill, trd_unlock_trade, qot_sub, qot_get_kl);
