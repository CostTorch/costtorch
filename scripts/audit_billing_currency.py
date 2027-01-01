"""Read the JSONL export from audit_billing_currency.sql; never modify billing data.

Reports inserted archive rows whose source did not specify BillingCurrency.
Output contains identifiers only, not raw source records or monetary amounts.
Legacy rows without source evidence must be assessed separately.
"""

import csv
import io
import json
import sys


def audit_delivery(delivery):
    raw_csv = delivery['raw_csv'].removeprefix('\ufeff')
    # The Rust CSV reader ignores empty physical records and a leading UTF-8 BOM.
    reader = (row for row in csv.reader(io.StringIO(raw_csv, newline=''), strict=True) if row)
    headers = next(reader)
    currency_index = headers.index('BillingCurrency') if 'BillingCurrency' in headers else None
    inserted = {row['ordinal']: row for row in delivery['rows']}
    findings = []
    for ordinal, record in enumerate(reader, 1):
        if ordinal not in inserted:
            continue
        row = inserted.pop(ordinal)
        if len(record) != len(headers):
            raise ValueError('Archived inserted row has a different field count')
        currency = record[currency_index].strip() if currency_index is not None else ''
        if not currency or currency.lower() == 'null':
            findings.append({
                'delivery_id': delivery['id'],
                'source_row_id': row['id'],
                'row_ordinal': ordinal,
                'stored_currency': row['currency'],
                'active': row['active'],
            })
    if inserted:
        raise ValueError('Archived inserted ordinal is absent from raw CSV')
    return findings


if __name__ == '__main__':
    # Match the practical limit of Python strings rather than csv's 128 KiB default.
    csv.field_size_limit(sys.maxsize)
    deliveries = findings = active = 0
    for line in sys.stdin:
        report = audit_delivery(json.loads(line))
        deliveries += 1
        for finding in report:
            print(json.dumps(finding))
            findings += 1
            active += int(finding['active'])
    print(json.dumps({'deliveries_examined': deliveries, 'suspect_archived_rows': findings,
                      'suspect_active_rows': active}), file=sys.stderr)
