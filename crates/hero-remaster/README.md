# hero-remaster

Repairs a hero mesh dumped from the player's own game and draws preview stills of it. Nothing here is game data, and the pictures it makes stay on the player's machine.

- `remaster MESH_DIR PARTS.cfg OUT.png [--face] [--yaw DEG] [--w W] [--h H] [--spp N] [--strands N] [--orig]`: welds the parts, closes the back of the skull, roots the ears, refines the surface, grows a three-layer coat and path traces it. `--orig` draws the dumped mesh. PARTS.cfg has one part a line: `KEY TEXTURE.png MASK.png|- fur|cloth ROUGHNESS`, the head first and the ears second.
- `texmatch TEXTURE_DIR COUNT MESH.glb...`: finds the texture a mesh wears, by how well each one agrees across the mesh's UV seams. Smooth pictures can score well by chance, so confirm with `uvover`.
- `uvover OUT.png PICTURE.png MESH.glb...`: the UV outlines over a picture. In the right one every outline sits on its painted piece.
- `ddspng OUT.png IN.dds.zst [WIDEST]`: a BC7 texture from a texture pack as a PNG.
- `texsheet`, `seams`, `loops`: decode raw dumps, survey open edges, print their points.
- `repair DUMP OUT --head KEY --ears KEY`: closes the skull and roots the ears in every pass's copy of the two meshes, each new point on its rim point's bones. Then `mesh-pack smooth OUT PACK --only-skinned`. DUMP has to hold every pass (a whole-frame dump): a pass left as it was fights the new surface for depth and shows as speckles.

The repaired mesh runs in rsx-gpu-replay. The strand coat is for stills only: in the game, fur is the engine's shells.
