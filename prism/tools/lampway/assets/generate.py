"""generate.py prompts.json [URL]     queue the pictures on a ComfyUI server"""
import json, sys, time, urllib.request, uuid
BASE = sys.argv[2] if len(sys.argv) > 2 else "http://127.0.0.1:8188"
JOBS = json.load(open(sys.argv[1]))
def post(p):
    r = urllib.request.Request(BASE + "/prompt", json.dumps({"prompt": p, "client_id": str(uuid.uuid4())}).encode(), {"Content-Type": "application/json"})
    return json.load(urllib.request.urlopen(r))["prompt_id"]
def graph(name, text, seed, w, h):
    return {
     "1": {"class_type": "UNETLoader", "inputs": {"unet_name": "z_image_turbo_bf16.safetensors", "weight_dtype": "default"}},
     "2": {"class_type": "CLIPLoader", "inputs": {"clip_name": "qwen_3_4b.safetensors", "type": "lumina2", "device": "default"}},
     "3": {"class_type": "VAELoader", "inputs": {"vae_name": "z_image_ae.safetensors"}},
     "4": {"class_type": "ModelSamplingAuraFlow", "inputs": {"model": ["1", 0], "shift": 3.0}},
     "5": {"class_type": "CLIPTextEncode", "inputs": {"clip": ["2", 0], "text": text}},
     "6": {"class_type": "ConditioningZeroOut", "inputs": {"conditioning": ["5", 0]}},
     "7": {"class_type": "EmptySD3LatentImage", "inputs": {"width": w, "height": h, "batch_size": 1}},
     "8": {"class_type": "KSampler", "inputs": {"model": ["4", 0], "positive": ["5", 0], "negative": ["6", 0], "latent_image": ["7", 0], "seed": seed, "steps": 8, "cfg": 1.0, "sampler_name": "res_multistep", "scheduler": "simple", "denoise": 1.0}},
     "9": {"class_type": "VAEDecode", "inputs": {"samples": ["8", 0], "vae": ["3", 0]}},
     "10": {"class_type": "SaveImage", "inputs": {"images": ["9", 0], "filename_prefix": f"{name}-{seed}"}}}
ids = {}
for j in JOBS:
    for seed in j["seeds"]:
        ids[post(graph(j["name"], j["text"], seed, j.get("w", 1024), j.get("h", 1024)))] = f'{j["name"]}-{seed}'
end = time.time() + 240
while ids and time.time() < end:
    time.sleep(1)
    for i in list(ids):
        h = json.load(urllib.request.urlopen(f"{BASE}/history/{i}"))
        if i in h:
            s = h[i]["status"]["status_str"]
            if s != "success": print(ids[i], s, json.dumps(h[i]["status"])[-600:])
            del ids[i]
print("left", len(ids))
