"""Compare the original HTML's resolved placements to Binnacle. Run from wheelhouse with Chrome and Playwright."""
from collections import Counter
import json
from pathlib import Path
import subprocess

from playwright.sync_api import sync_playwright


def reference():
    with sync_playwright() as pw:
        browser = pw.chromium.launch(channel='chrome', headless=True)
        page = browser.new_page()
        page.goto(Path('docs/design/presentations-prototype.html').resolve().as_uri())
        result = page.evaluate("""() => {
          const fields = GROUP_BY.filter(x => x !== 'none');
          const rows = ITEMS.map(it => ({id:it.id, order:it.order, fields:fields.map(f => LEVEL_KEYS[f].keys(it))}));
          const cases = [];
          function add(name, s) {
            const levels = s.levels.filter(l => l.by !== 'none').map(l => ({...l,order:LEVEL_KEYS[l.by].order}));
            const expected = runStructure(ITEMS, s).groups.flatMap(g => g.clusters.map(c =>
              [levels.length === 1 ? [g.key] : [g.key,c.key], c.entries.map(e => e.it.id)]));
            cases.push({name, levels, kinds:s.filter.kinds, expected});
          }
          for(const [name,p] of Object.entries(NAMED['built-in'])) add(name,p.structure);
          for(const by of fields) for(const inner of fields) if(inner !== by)
            for(const many of ['each','first','mixed']) for(const none of ['hide','overflow'])
              add([by,inner,many,none].join('/'),{...BASE_P.structure,levels:[{by,many,none},{by:inner,many,none}]});
          return {cases,rows,fields};
        }""")
        browser.close()
        return result


def keyed(leaves):
    result = {tuple(path): members for path, members in leaves}
    assert len(result) == len(leaves)
    return result


fixture = reference()
cases = fixture['cases']
assert len(fixture['rows']) == len({row['id'] for row in fixture['rows']}) == 111
assert len(cases) == 186, 'review changes to the prototype and its cases'
assert {c['name'] for c in cases[:6]} == {
    'Overview', 'Convoys by host', 'Agents by host', 'Cost vs revenue', 'Index', 'Agents by spend',
}
expected = [case.pop('expected') for case in cases]
proc = subprocess.run(['cargo', 'run', '--quiet', '--locked', '--release', '-p', 'wheelhouse-core',
                       '--example', 'overview-structure'], input=json.dumps(fixture), text=True, stdout=subprocess.PIPE, check=True)
observed = list(map(json.loads, proc.stdout.splitlines()))
assert len(cases) == len(observed)
print(len(fixture['rows']), 'source items')
counts = Counter()
for case, want, got in zip(cases, expected, observed):
    if keyed(want) != keyed(got):
        outcome = 'membership or item order differs'
    elif want != got:
        outcome = 'group order differs'
    else:
        outcome = 'exact match'
    counts[outcome] += 1
    if '/' not in case['name'] or (outcome.startswith('membership') and counts[outcome] <= 3):
        print(case['name'], len(got), 'paths', sum(len(ids) for _, ids in got), 'placements', outcome)
print(dict(counts))
assert counts['exact match'] == len(cases)
