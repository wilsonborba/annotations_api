-- Store optional In Progress and Cancelled Plane workflow state ids per owner container.
ALTER TABLE owner_plane_containers ADD COLUMN IF NOT EXISTS in_progress_state_id TEXT;
ALTER TABLE owner_plane_containers ADD COLUMN IF NOT EXISTS cancelled_state_id TEXT;
