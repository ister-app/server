package app.ister.core.repository;

import app.ister.core.entity.PhotoPlaceEntity;
import org.springframework.data.jpa.repository.JpaRepository;
import org.springframework.data.jpa.repository.Modifying;
import org.springframework.data.jpa.repository.Query;
import org.springframework.data.repository.query.Param;

import java.util.Collection;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

public interface PhotoPlaceRepository extends JpaRepository<PhotoPlaceEntity, UUID> {
    @Query("SELECT p FROM PhotoPlaceEntity p WHERE p.name = :name AND COALESCE(p.state, '') = COALESCE(:state, '') "
            + "AND COALESCE(p.countryCode, '') = COALESCE(:countryCode, '')")
    List<PhotoPlaceEntity> findSame(@Param("name") String name, @Param("state") String state, @Param("countryCode") String countryCode);
}
