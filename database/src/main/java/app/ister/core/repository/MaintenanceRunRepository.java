package app.ister.core.repository;

import app.ister.core.entity.MaintenanceRunEntity;
import org.springframework.data.jpa.repository.JpaRepository;

import java.util.List;
import java.util.Optional;
import java.util.UUID;

public interface MaintenanceRunRepository extends JpaRepository<MaintenanceRunEntity, UUID> {

    Optional<MaintenanceRunEntity> findByJobAndDirectoryName(String job, String directoryName);

    List<MaintenanceRunEntity> findAllByOrderByJobAscDirectoryNameAsc();
}
