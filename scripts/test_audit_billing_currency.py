"""Run with: python3 -B -m unittest discover -s scripts -p 'test_audit_*.py'."""

import unittest

from audit_billing_currency import audit_delivery


class CurrencyAuditTests(unittest.TestCase):
    def test_missing_header_and_explicit_currency(self):
        for csv, expected in [
            ('EffectiveCost\n10\n', 1),
            ('BillingCurrency,EffectiveCost\nUSD,10\n', 0),
            ('BillingCurrency,EffectiveCost\nEUR,10\n', 0),
            ('\ufeffBillingCurrency,EffectiveCost\nUSD,10\n', 0),
            ('\nBillingCurrency,EffectiveCost\n\nUSD,10\n', 0),
        ]:
            report = audit_delivery({
                'id': 7, 'raw_csv': csv,
                'rows': [{'id': 9, 'ordinal': 1, 'currency': 'USD', 'active': True}],
            })
            self.assertEqual(len(report), expected)

    def test_logical_ordinals_nulls_and_replaced_rows(self):
        report = audit_delivery({
            'id': 7,
            'raw_csv': 'BillingCurrency,Note\nUSD,"two\nlines"\n NuLl ,x\nEUR,x\n',
            'rows': [{'id': 9, 'ordinal': 2, 'currency': 'USD', 'active': False}],
        })
        self.assertEqual(report, [{'delivery_id': 7, 'source_row_id': 9,
                                  'row_ordinal': 2, 'stored_currency': 'USD',
                                  'active': False}])

    def test_rejected_rows_are_not_reported(self):
        self.assertEqual(audit_delivery({'id': 7, 'raw_csv': 'BillingCurrency\nNULL\n',
                                        'rows': []}), [])

    def test_invalid_ordinal_fails_closed(self):
        with self.assertRaises(ValueError):
            audit_delivery({'id': 7, 'raw_csv': 'BillingCurrency\nUSD\n',
                            'rows': [{'id': 9, 'ordinal': 2}]})
