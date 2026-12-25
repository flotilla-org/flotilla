"""Emit a Clang VFS overlay for the optional miniature timing run."""
import json
from pathlib import Path

repo = Path(__file__).resolve().parents[2]
out = repo / 'target/miniature-overlay'
out.mkdir(exist_ok=True)
roots = []


def overlay(file, anchor, extra):
    source = repo / 'wheelhouse/native/src' / file
    copy = out / source.name
    code = source.read_text()
    assert code.count(anchor) == 1
    copy.write_text(code.replace(anchor, extra))
    roots.append({'type': 'file', 'name': str(source), 'external-contents': str(copy)})


overlay('render/metal/render_metal.c', 'double submitted = CACurrentMediaTime();', '''
          double submitted = CACurrentMediaTime();
          [command_buffer addCompletedHandler:^(id<MTLCommandBuffer> buf){
            fprintf(stderr,"gpu %llu %.9f %.3f\\n",serial,submitted,1e6*(buf.GPUEndTime-buf.GPUStartTime));
          }];''')
overlay('uishell/uishell_ambient.c', '    uishell_ambient_garden(a);', '''
    if(r_handle_match(a->garden,r_handle_zero()))
    {
      U64 began = now_time_us();
      uishell_ambient_garden(a);
      fprintf(stderr,"bake %llu %.9f\\n",now_time_us()-began,CACurrentMediaTime());
    }''')
print(json.dumps({'version': 0, 'roots': roots}))
