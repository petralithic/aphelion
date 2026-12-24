// Ray tracing's set 1 for the fog pass (shaders.rs puts this file, rt_list_read.hlsl and
// rt_lights.hlsl just before scene_fog.hlsl).
// @if RT_SHADOWS
#if RT_SHADOWS
// Naming ph_rt_req makes the fog pass a tracing draw, so the backend binds set 1 and gives it
// mode 3 in late mode (PH_RT_LATE). `list`: the light-list page's offset in a half of the
// visibility buffer (Perihelion rsx/rt/list.rs).
struct PhRtPush { float4 vp; int base; uint on; float scale; uint pad; uint mode; uint bit; uint width; uint cap; uint height; uint list; };
[[vk::push_constant]] ConstantBuffer<PhRtPush> ph_rt;
[[vk::binding(1, 1)]] RWByteAddressBuffer ph_rt_req;
#endif
// @endif
