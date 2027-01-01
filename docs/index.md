---
layout: home
title: CostTorch documentation
hero:
  name: CostTorch
  text: Understand your cloud bill.
  tagline: Explore FOCUS™ billing data on your own infrastructure. Start with a sample, then trace a cost from a chart back to its source.
  actions:
    - theme: brand
      text: Run the sample
      link: /getting-started/quick-start
    - theme: alt
      text: Browse the glossary
      link: /glossary
features:
  - title: Analyze spend
    details: Compare two periods, find the services behind a change, and check whether a total is complete.
    link: /getting-started/explore
    linkText: Walk through Cost Explorer
  - title: Run CostTorch
    details: Set up a private installation, connect storage, and verify that imports are arriving.
    link: /operations/deploy
    linkText: Plan a deployment
  - title: Build and verify
    details: Follow a request through the Rust workspace, reproduce a calculation, or change the embedded UI.
    link: /contributing/architecture
    linkText: Read the architecture
---

## What is CostTorch?

CostTorch is an open-source, self-hosted cost explorer. It reads billing exports in the [FOCUS™ format](./concepts/data-model.md), stores them in PostgreSQL®, and gives you a web interface, a [command line](./reference/cli.md) and a [query API](./reference/api.md). The documentation site does not connect to your deployment.

These pages follow the **main** branch. For an older installation, use the revision in the app footer to find the matching `docs/` directory in the [repository](https://github.com/CostTorch/costtorch).
