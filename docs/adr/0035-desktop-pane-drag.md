# ADR 0035 — Dragging desktop pane views

## Context

A tab can show shells from different daemons, including sessions with the
same name on different hosts. Rearranging the desktop must preserve every
attachment. A terminal processes both egui widget responses and raw pointer
events for applications with mouse reporting enabled.

## Decision

The client tracks each drag in its native window. A primary press on a grip
reserves pointer input across the canvas until release. Cancellation drops
the proposed layout immediately and keeps that reservation through release.
A changed tab or split tree invalidates the drag.

Hit testing uses the original tree and the same rounded boundaries as
drawing. The client computes a candidate tree keyed by session and placement.
An edge move collapses the source parent before splitting the destination.
The renderer supplies the cell metrics for checking both new panes. Only
the highlighted rectangle and label use the candidate during preview.

On a valid release the client installs that tree after drawing, focuses the
source session and requests another frame. Normal grid sizing and layout
persistence then see the new positions. The terminal map, wire protocol and
saved layout schema stay unchanged.

## Alternatives and trade-offs

Editing the live tree during a drag could move the hit targets, trigger PTY
resizes and persist an intermediate state. A server pane operation would
change the session topology and could not span daemons. Keeping the original
and candidate desktop trees costs memory proportional to the bounded number
of views. Neither copy contains terminal content. The gesture is limited to
visible panes in one tab.
