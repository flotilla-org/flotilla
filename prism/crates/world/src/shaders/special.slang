// Course-only road tags cannot carry the positive world-space offset.
static const float SpectralRoadOffset = 4.;
static const float RoadOffset = 5.;
static const float RoadMidpointOffset = (SpectralRoadOffset + RoadOffset)*.5;

// Equipment uses its own vertex payload and a continuous metal fraction.
static const float MatAlloy = 11.;
static const float MatCue = 12.;
static const float MatLamp = 13.;
static const float MatPad = 14.;
