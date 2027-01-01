import React from 'react'
import { createRoot } from 'react-dom/client'
import { BrowserRouter, Navigate, Route, Routes, useLocation, useParams } from 'react-router-dom'

import { AppShell } from './AppShell.jsx'
import { CostExplorer } from './CostExplorer.jsx'
import { DimensionDrafts, DimensionDraftWorkspace } from './Proposals.jsx'
import { Dimensions } from './Dimensions.jsx'
import { PublishedCharts, PublishedChart } from './components/proposals/PublishedCharts.jsx'
import { PublicationHistory } from './components/proposals/PublicationHistory.jsx'
import { Ingestion } from './Ingestion.jsx'
import './styles.css'

function LegacyDraftLink() {
  const { id } = useParams()
  const { search, hash } = useLocation()
  return <Navigate to={`/dimensions/drafts${id ? `/${encodeURIComponent(id)}` : ''}${search}${hash}`} replace />
}

createRoot(document.getElementById('root')).render(
  <React.StrictMode>
    <BrowserRouter>
      <Routes>
        <Route element={<AppShell />}>
          <Route index element={<Navigate to="/explore" replace />} />
          <Route path="explore" element={<CostExplorer />} />
          <Route path="ingestion" element={<Ingestion />} />
          <Route path="dimensions/drafts" element={<DimensionDrafts />} />
          <Route path="dimensions/drafts/:id" element={<DimensionDraftWorkspace />} />
          <Route path="proposals" element={<LegacyDraftLink />} />
          <Route path="proposals/:id" element={<LegacyDraftLink />} />
          <Route path="library" element={<Navigate to="/charts" replace />} />
          <Route path="charts" element={<PublishedCharts />} />
          <Route path="dimensions/history" element={<PublicationHistory />} />
          <Route path="charts/:name" element={<PublishedChart />} />
          <Route path="dimensions" element={<Dimensions />} />
          <Route path="*" element={<Navigate to="/explore" replace />} />
        </Route>
      </Routes>
    </BrowserRouter>
  </React.StrictMode>
)
