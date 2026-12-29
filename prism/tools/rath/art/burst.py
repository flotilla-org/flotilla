"""Simulate a fire burst or a rising plume. fire.py renders the volumes it leaves
in OUT_DIR/cache/data.
    blender -b -P burst.py -- burst|plume OUT_DIR"""
import bpy, sys, os
kind, out = sys.argv[sys.argv.index("--") + 1:][:2]
os.makedirs(out, exist_ok=True)
FRAMES = 64
bpy.ops.wm.read_factory_settings(use_empty=True)
C = bpy.context; s = C.scene
s.frame_start, s.frame_end = 1, FRAMES
bpy.ops.mesh.primitive_cube_add(size=1, location=(0, 0, 2.)); dom = C.object; dom.scale = (4, 4, 4.4)
bpy.ops.object.transform_apply(scale=True)
bpy.ops.object.modifier_add(type="FLUID"); f = dom.modifiers[0]; f.fluid_type = "DOMAIN"; d = f.domain_settings
d.domain_type = "GAS"; d.resolution_max = 144; d.use_adaptive_domain = False
d.cache_directory = os.path.join(out, "cache"); d.cache_type = "ALL"; d.cache_frame_start, d.cache_frame_end = 1, FRAMES
d.vorticity = .35; d.burning_rate = .55 if kind == "burst" else .8; d.flame_smoke = 1.1; d.flame_vorticity = .7
d.flame_max_temp = 3.2; d.alpha = .3; d.beta = 1.1
d.use_dissolve_smoke = True; d.dissolve_speed = 40; d.use_noise = False; d.time_scale = .8 if kind == "burst" else 1.1
for b in ("front", "back", "left", "right", "top", "bottom"):
    setattr(d, f"use_collision_border_{b}", False)
bpy.ops.mesh.primitive_ico_sphere_add(radius=.42 if kind == "burst" else .34, subdivisions=4, location=(0, 0, .45)); e = C.object
t = bpy.data.textures.new("n", "CLOUDS"); t.noise_scale = .22
m = e.modifiers.new("lump", "DISPLACE"); m.texture = t; m.strength = .9
bpy.ops.object.modifier_add(type="FLUID"); g = e.modifiers[-1]; g.fluid_type = "FLOW"; w = g.flow_settings
w.flow_type = "BOTH"; w.flow_behavior = "INFLOW"; w.fuel_amount = 1.6 if kind == "burst" else .9; w.temperature = 2.; w.density = .9
w.use_initial_velocity = True; w.velocity_normal = 5. if kind == "burst" else .3; w.velocity_coord = (0, 0, 2.6 if kind == "burst" else 1.4)
if kind == "burst":
    w.use_inflow = True; w.keyframe_insert("use_inflow", frame=1); w.use_inflow = False; w.keyframe_insert("use_inflow", frame=7)
e.hide_render = True
bpy.ops.object.select_all(action="DESELECT"); dom.select_set(True); C.view_layer.objects.active = dom
bpy.ops.fluid.bake_all()
print("BAKED")
