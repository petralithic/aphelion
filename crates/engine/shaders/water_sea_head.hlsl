// The flash-light buffer for the open water (water_sea.hlsl), which has no frame inputs (and
// so no fx_inputs.hlsl, which declares it for the rest): ripples read the clock and impacts in it.
// @if WATER_RIPPLES
[[vk::binding(79, 0)]] RWByteAddressBuffer rsx_fx_lights;
// @endif
