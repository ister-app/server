package app.ister.core.entity;


import jakarta.persistence.*;
import lombok.AccessLevel;
import lombok.Getter;
import lombok.NoArgsConstructor;
import lombok.Setter;
import lombok.experimental.SuperBuilder;


/**
 * A reverse-geocoded locality photos were taken in; one row per distinct place.
 */
@Entity
@Table(name = "photo_place_entity")
@Getter
@Setter
@SuperBuilder
@NoArgsConstructor(access = AccessLevel.PUBLIC)
public class PhotoPlaceEntity extends BaseEntity {

    @Column(nullable = false)
    private String name;

    private String state;

    private String country;

    @Column(length = 8)
    private String countryCode;

    @Column(nullable = false)
    private double latitude;

    @Column(nullable = false)
    private double longitude;
}
