// One small inline SVG icon set (24×24 grid, `currentColor`).

import type { SVGProps } from "react";

type IconProps = SVGProps<SVGSVGElement> & { size?: number };

function Icon({ size = 18, children, ...rest }: IconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.8}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
      {...rest}
    >
      {children}
    </svg>
  );
}

export const PlayIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M7 4.5v15l12.5-7.5z" fill="currentColor" stroke="none" />
  </Icon>
);
export const PauseIcon = (p: IconProps) => (
  <Icon {...p}>
    <rect x="6" y="4.5" width="4" height="15" rx="1" fill="currentColor" stroke="none" />
    <rect x="14" y="4.5" width="4" height="15" rx="1" fill="currentColor" stroke="none" />
  </Icon>
);
export const PreviousIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M18 5v14L8 12z" fill="currentColor" stroke="none" />
    <path d="M6 5v14" strokeWidth={2.2} />
  </Icon>
);
export const NextIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M6 5v14l10-7z" fill="currentColor" stroke="none" />
    <path d="M18 5v14" strokeWidth={2.2} />
  </Icon>
);
export const RepeatIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M17 2l3 3-3 3" />
    <path d="M4 11V9a4 4 0 0 1 4-4h12" />
    <path d="M7 22l-3-3 3-3" />
    <path d="M20 13v2a4 4 0 0 1-4 4H4" />
  </Icon>
);
export const RepeatOneIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M17 2l3 3-3 3" />
    <path d="M4 11V9a4 4 0 0 1 4-4h12" />
    <path d="M7 22l-3-3 3-3" />
    <path d="M20 13v2a4 4 0 0 1-4 4H4" />
    <path d="M11 10l1.5-1v6" strokeWidth={1.6} />
  </Icon>
);
/** Autoplay: an endless loop; Artist adds a small figure under it, Genre a small tag. */
const AUTOPLAY_LOOP =
  "M12 10c-1.8-2.4-3.4-3.5-5-3.5a3.5 3.5 0 0 0 0 7c1.6 0 3.2-1.1 5-3.5s3.4-3.5 5-3.5a3.5 3.5 0 0 1 0 7c-1.6 0-3.2-1.1-5-3.5z";
export const AutoplayIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d={AUTOPLAY_LOOP} transform="translate(0 2)" />
  </Icon>
);
export const AutoplayArtistIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d={AUTOPLAY_LOOP} transform="translate(0 -1.5)" />
    <circle cx="12" cy="16.6" r="1.6" strokeWidth={1.5} />
    <path d="M9.2 21.5a2.8 2.8 0 0 1 5.6 0" strokeWidth={1.5} />
  </Icon>
);
export const AutoplayGenreIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d={AUTOPLAY_LOOP} transform="translate(0 -1.5)" />
    <path d="M9 16.2h3.6l2.4 2.65-2.4 2.65H9z" strokeWidth={1.5} />
  </Icon>
);
export const VolumeIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M4 9v6h4l5 4V5L8 9z" fill="currentColor" stroke="none" />
    <path d="M16 9a4 4 0 0 1 0 6" />
    <path d="M18.5 6.5a7.5 7.5 0 0 1 0 11" />
  </Icon>
);
export const VolumeMutedIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M4 9v6h4l5 4V5L8 9z" fill="currentColor" stroke="none" />
    <path d="M16.5 9.5l5 5M21.5 9.5l-5 5" />
  </Icon>
);
export const QueueIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M4 6h12M4 12h12M4 18h8" />
    <path d="M17 15v6l4-3z" fill="currentColor" stroke="none" />
  </Icon>
);
/** Lyrics: lines of text beside a small microphone. */
export const LyricsIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M3 6h9M3 11h7M3 16h5" />
    <rect x="15" y="4" width="5" height="9" rx="2.5" />
    <path d="M13 11a4.5 4.5 0 0 0 9 0M17.5 15.5V20" />
  </Icon>
);
export const CloseIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M6 6l12 12M18 6L6 18" />
  </Icon>
);
/** Full screen: four corners pointing out. */
export const FullscreenIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M4 9V4h5M15 4h5v5M20 15v5h-5M9 20H4v-5" />
  </Icon>
);
/** Leave full screen: four corners pointing in. */
export const ExitFullscreenIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M9 4v5H4M20 9h-5V4M15 20v-5h5M4 15h5v5" />
  </Icon>
);
export const SearchIcon = (p: IconProps) => (
  <Icon {...p}>
    <circle cx="11" cy="11" r="6.5" />
    <path d="M20 20l-4.2-4.2" />
  </Icon>
);
export const ArtistIcon = (p: IconProps) => (
  <Icon {...p}>
    <circle cx="12" cy="8" r="4" />
    <path d="M4.5 20a7.5 7.5 0 0 1 15 0" />
  </Icon>
);
export const AlbumIcon = (p: IconProps) => (
  <Icon {...p}>
    <circle cx="12" cy="12" r="8.5" />
    <circle cx="12" cy="12" r="2" />
  </Icon>
);
/** Genres: a label tag. */
export const GenreIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M3.5 12.2V4.5a1 1 0 0 1 1-1h7.7l8.3 8.3a1 1 0 0 1 0 1.4l-7.3 7.3a1 1 0 0 1-1.4 0z" />
    <circle cx="8" cy="8" r="1.5" />
  </Icon>
);
export const FolderIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M3.5 7a2 2 0 0 1 2-2h4l2 2h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z" />
  </Icon>
);
export const AlertIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M12 3.5l9.5 16.5h-19z" />
    <path d="M12 10v4.5M12 17.5v.01" />
  </Icon>
);
export const ShuffleIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M3.5 7h3.5c4 0 6 10 10 10h3.5M3.5 17h3.5c1.6 0 2.8-1.6 3.9-3.6M13.1 9.6C14.2 7.6 15.4 7 17 7h3.5" />
    <path d="M18 4.5l2.5 2.5-2.5 2.5M18 14.5l2.5 2.5-2.5 2.5" />
  </Icon>
);
export const MoreIcon = (p: IconProps) => (
  <Icon {...p}>
    <circle cx="5.5" cy="12" r="1.4" fill="currentColor" stroke="none" />
    <circle cx="12" cy="12" r="1.4" fill="currentColor" stroke="none" />
    <circle cx="18.5" cy="12" r="1.4" fill="currentColor" stroke="none" />
  </Icon>
);
export const BackIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M15 5l-7 7 7 7" />
  </Icon>
);
/** Save the queue as a playlist: the playlist lines with a plus. */
export const PlaylistAddIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M4 6h11M4 11h11M4 16h6" />
    <path d="M17.5 13v8M13.5 17h8" />
  </Icon>
);
/** Clear the queue: a broom. */
export const BroomIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M13 11l7.5-7.5" />
    <path d="M11 9l4 4" />
    <path d="M11 9l-6.5 4.5-1 7 7-1L15 13" />
    <path d="M7 16.5l-1.5 3M10 17.5l-.8 1.8" />
  </Icon>
);
export const ForwardIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M9 5l7 7-7 7" />
  </Icon>
);
export const HomeIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M4 10.5L12 4l8 6.5" />
    <path d="M6.5 9v10.5h11V9" />
    <path d="M10 19.5v-5h4v5" />
  </Icon>
);
/** The local library (this computer). */
export const LocalIcon = (p: IconProps) => (
  <Icon {...p}>
    <rect x="3.5" y="5" width="17" height="11" rx="1.5" />
    <path d="M9 19.5h6M12 16v3.5" />
  </Icon>
);
/** A Navidrome server. */
export const ServerIcon = (p: IconProps) => (
  <Icon {...p}>
    <rect x="4" y="4.5" width="16" height="6" rx="1.5" />
    <rect x="4" y="13.5" width="16" height="6" rx="1.5" />
    <path d="M7.5 7.5h.01M7.5 16.5h.01" strokeWidth={2.6} />
  </Icon>
);
/** Mixes: two overlapping circles (ingredients blended). */
export const MixIcon = (p: IconProps) => (
  <Icon {...p}>
    <circle cx="9" cy="12" r="5.5" />
    <circle cx="15" cy="12" r="5.5" />
  </Icon>
);
export const PlusIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M12 5v14M5 12h14" />
  </Icon>
);
/** Library: records on a shelf. */
export const LibraryIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M5 4.5v15M9.5 4.5v15" />
    <path d="M13.5 5.5l4.5-1.2 2.6 14.8-4.5 1.2z" />
  </Icon>
);
/** Preferences: three sliders. */
export const SlidersIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M4 7h9M17 7h3M4 12h3M11 12h9M4 17h11M19 17h1" />
    <circle cx="15" cy="7" r="2" />
    <circle cx="9" cy="12" r="2" />
    <circle cx="17" cy="17" r="2" />
  </Icon>
);
/** The coda sign (𝄌): an upright oval crossed by a vertical and a horizontal line. */
export const CodaSignIcon = (p: IconProps) => (
  <Icon {...p}>
    <ellipse cx="12" cy="12" rx="5" ry="7" />
    <path d="M12 2v20M3 12h18" />
  </Icon>
);

/** Covers (a grid of tiles). */
export const GridIcon = (p: IconProps) => (
  <Icon {...p}>
    <rect x="4" y="4" width="7" height="7" rx="1.8" />
    <rect x="13" y="4" width="7" height="7" rx="1.8" />
    <rect x="4" y="13" width="7" height="7" rx="1.8" />
    <rect x="13" y="13" width="7" height="7" rx="1.8" />
  </Icon>
);

/** List (rows). */
export const ListIcon = (p: IconProps) => (
  <Icon {...p}>
    <path d="M9 6h11M9 12h11M9 18h11" />
    <circle cx="4.5" cy="6" r="1" fill="currentColor" stroke="none" />
    <circle cx="4.5" cy="12" r="1" fill="currentColor" stroke="none" />
    <circle cx="4.5" cy="18" r="1" fill="currentColor" stroke="none" />
  </Icon>
);
