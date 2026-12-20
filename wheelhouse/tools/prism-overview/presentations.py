"""Compare the HTML's actual resolved Overview to Wheelhouse's default parent grouping."""
import json
from pathlib import Path
import subprocess
from playwright.sync_api import sync_playwright

with sync_playwright() as pw:
    browser = pw.chromium.launch(channel='chrome', headless=True)
    page = browser.new_page(viewport={'width': 1540, 'height': 980})
    page.goto(Path('docs/design/presentations-prototype.html').resolve().as_uri())
    items, expected = page.evaluate("""() => [
      ITEMS.map(({id,kind,title,parent}) => ({id,kind,title,parent})),
      tree.groups.flatMap(g => g.clusters.map(c => [g.title,c.title,c.entries.map(e => e.it.id)]))
    ]""")
    browser.close()

by_id = {i['id']: i for i in items}


def path(item):
    chain = []
    while item:
        key = item['id']
        chain.append([key, item['kind'], item['title']])
        parent = item['parent']
        item = by_id.get(parent)
        if parent and not item:
            assert parent.startswith('project:')
            chain.append([parent, 'project', parent.partition(':')[2]])
    return chain[::-1]


result = subprocess.run(['cargo', 'run', '--quiet', '--release', '--locked', '-p', 'prism-overview',
                         '--example', 'structure'], input=json.dumps(list(map(path, items))),
                        text=True, stdout=subprocess.PIPE, check=True)
observed = [json.loads(line) for line in result.stdout.splitlines()]


def membership(clusters):
    flat = {item: (group, title, members) for group, title, members in clusters for item in members}
    assert len(flat) == sum(len(ids) for _, _, ids in clusters)
    assert set(flat) == set(by_id)
    return flat


a, b = membership(expected), membership(observed)
different = [item for item in a if a[item] != b[item]]
print(len(items), 'items, clusters HTML/native', len(expected), len(observed), 'different', len(different))
for key in different:
    print(key, a[key][:2], '->', b[key][:2])
assert all(by_id[item]['kind'] in ('terminal', 'workspace') for item in different)
