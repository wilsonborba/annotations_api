-- Store optional In Progress and Cancelled Plane workflow state ids per owner container.
ALTER TABLE owner_plane_containers ADD COLUMN in_progress_state_id TEXT;
ALTER TABLE owner_plane_containers ADD COLUMN cancelled_state_id TEXT;
