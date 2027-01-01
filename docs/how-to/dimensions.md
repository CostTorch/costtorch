# Define a grouping

A grouping turns repeated filter logic into a reusable label. For example, classify resources by a team tag and leave untagged spend visible.

![Dimensions library with published, drafts and history tabs, standard fields, tag dimensions and saved rules](../public/dimensions-library.webp)

This synthetic example shows a writer workspace. In read-only mode, inspect existing definitions instead of trying to publish one.

1. In **Dimensions**, check **Tags** and **Standard fields**. If an existing field answers the question, group by it directly in Cost Explorer.
2. Choose **New grouping**. Give the grouping a stable name such as `team` and a readable label.
3. Add a rule matching the team's actual tag value. For example, assign resources tagged `Team=Platform` to Platform. Set a fallback such as Unassigned rather than hiding unmatched rows.
4. Preview a representative interval. Inspect both matched and unmatched spend. Test a row matching more than one condition and check rule ordering.
5. Save the draft, review the change set, and validate it. Resolve any conflicts or failed checks. An authorized publisher can commit the reviewed change.
6. Group by the published dimension over the same period and currency as the baseline. Verify the total still matches, including Unassigned.

A grouping labels a charge. An allocation divides shared spend among recipients. If a USD 90 network pool is distributed in proportion to direct spend of USD 200 and USD 100, the two teams receive USD 60 and USD 30. The overall total remains USD 390. Follow [Allocate shared costs](allocate-shared-costs.md) to publish that rule.
