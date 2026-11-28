"""Parse one bounded HTML document; this worker never owns a browser."""
import json
import sys
from importlib.metadata import version

from scrapling.parser import Selector


def extract(request):
    if request['schema_version'] != 1:
        raise ValueError('Unsupported schema version')
    result = dict(schema_version=1, job_id=request['job_id'], status='succeeded',
                  rows=[], warnings=[], truncated=request['truncated'],
                  runtime_version=version('scrapling'))
    remaining = min(request['max_bytes'], 32768)
    selector = Selector(request['html_snapshot'], adaptive=False)
    try:
        for expression in request['selectors']:
            row = []
            for match in selector.css(expression):
                if len(row) >= 200 or remaining <= 0:
                    result['truncated'] = True
                    break
                item = match.get()
                if item is None:
                    continue
                data = item.encode('utf-8')
                if len(data) > remaining:
                    result['truncated'] = True
                    row.append(data[:remaining].decode('utf-8', errors='ignore'))
                    remaining = 0
                    break
                row.append(item)
                remaining -= len(data)
            result['rows'].append(row)
    except Exception:
        result.update(status='invalid_selector', rows=[], warnings=['Invalid CSS selector'])
    return result


if __name__ == '__main__':
    with open(sys.argv[1], encoding='utf-8') as source:
        request = json.load(source)
    print(json.dumps(extract(request), ensure_ascii=True, separators=(',', ':')))
