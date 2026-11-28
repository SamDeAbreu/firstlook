# Colormaps: sources and licenses

FirstLook includes 270 colormaps, sampled at 256 points from their original
packages by `scripts/gen_colormaps.py`. Reversed versions are not stored; any map can be
reversed in the app.

| Source | License | Maps |
|---|---|---|
| matplotlib (van der Walt, Smith, Firing) | CC0-1.0 | 5: viridis, plasma, inferno, magma, cividis |
| ColorBrewer (via matplotlib) | Apache-2.0 (ColorBrewer, Cynthia Brewer) | 35: Greys, Purples, Blues, Greens, Oranges, Reds, YlOrBr, YlOrRd, OrRd, PuRd, RdPu, BuPu, GnBu, PuBu, YlGnBu, PuBuGn, BuGn, YlGn, PiYG, PRGn, BrBG, PuOr, RdGy, RdBu, RdYlBu, RdYlGn, Spectral, Pastel1, Pastel2, Paired, Accent, Dark2, Set1, Set2, Set3 |
| matplotlib | Matplotlib license (PSF-based) | 42: binary, gist_yarg, gist_gray, gray, bone, pink, spring, summer, autumn, winter, cool, Wistia, hot, afmhot, gist_heat, copper, coolwarm, bwr, seismic, twilight, twilight_shifted, hsv, tab10, tab20, tab20b, tab20c, flag, prism, ocean, gist_earth, terrain, gist_stern, gnuplot, gnuplot2, CMRmap, cubehelix, brg, gist_rainbow, rainbow, jet, nipy_spectral, gist_ncar |
| Okabe & Ito (via matplotlib) | Matplotlib license (PSF-based) | 1: okabe_ito |
| Google (via matplotlib) | Apache-2.0 | 1: turbo |
| cmocean (Thyng et al.) | MIT | 21: algae, amp, balance, curl, deep, delta, dense, diff, haline, ice, matter, oxy, phase, rain, solar, speed, tarn, tempo, thermal, topo, turbid |
| Scientific Colour Maps (Crameri) | MIT | 39: acton, bam, bamO, bamako, batlow, batlowK, batlowW, berlin, bilbao, broc, brocO, buda, bukavu, cork, corkO, davos, devon, fes, glasgow, grayC, hawaii, imola, lajolla, lapaz, lipari, lisbon, managua, navia, nuuk, oleron, oslo, roma, romaO, tofino, tokyo, turku, vanimo, vik, vikO |
| CMasher (van der Velden) | BSD-3-Clause | 57: amber, amethyst, apple, arctic, bubblegum, chroma, cmr.copper, copper_s, cosmic, dusk, eclipse, ember, emerald, emergency, emergency_s, fall, flamingo, freeze, fusion, gem, ghostlight, gothic, guppy, holly, horizon, iceburn, infinity, infinity_s, jungle, lavender, lilac, neon, neutral, nuclear, cmr.ocean, pepper, pride, prinsenvlag, rainforest, redshift, sapphire, savanna, seasons, seasons_s, seaweed, sepia, sunburst, swamp, torch, toxic, tree, tropical, viola, voltage, waterlily, watermelon, wildfire |
| colorcet (Kovesi, CET) | CC-BY-4.0 | 66: CET_C1, CET_C10, CET_C11, CET_C2, CET_C3, CET_C4, CET_C5, CET_C6, CET_C7, CET_C8, CET_C9, CET_CBC1, CET_CBC2, CET_CBD1, CET_CBD2, CET_CBL1, CET_CBL2, CET_CBL3, CET_CBL4, CET_CBTC1, CET_CBTC2, CET_CBTD1, CET_CBTL1, CET_CBTL2, CET_CBTL3, CET_CBTL4, CET_D1, CET_D10, CET_D11, CET_D12, CET_D13, CET_D1A, CET_D2, CET_D3, CET_D4, CET_D6, CET_D7, CET_D8, CET_D9, CET_I1, CET_I2, CET_I3, CET_L1, CET_L10, CET_L11, CET_L12, CET_L13, CET_L14, CET_L15, CET_L16, CET_L17, CET_L18, CET_L19, CET_L2, CET_L20, CET_L3, CET_L4, CET_L5, CET_L6, CET_L7, CET_L8, CET_L9, CET_R1, CET_R2, CET_R3, CET_R4 |
| colorcet (Glasbey) | CC-BY-4.0 | 3: glasbey, glasbey_dark, glasbey_light |

Credits:

- matplotlib: viridis, plasma, inferno, magma, cividis by Stéfan van der Walt, Nathaniel J. Smith,
  Eric Firing and Jamie R. Nuñez (CC0); other maps under the Matplotlib license.
- ColorBrewer: Cynthia Brewer, Mark Harrower and The Pennsylvania State University (Apache-2.0).
- turbo: Copyright 2019 Google LLC (Apache-2.0).
- cmocean: Thyng, K. M., Greene, C. A., Hetland, R. D., Zimmerle, H. M., & DiMarco, S. F. (2016).
  True colors of oceanography. Oceanography 29(3), 9–13. MIT license.
- Scientific Colour Maps: Crameri, F. (2018). Scientific colour maps. Zenodo.
  doi:10.5281/zenodo.1243862. MIT license.
- CMasher: van der Velden, E. (2020). CMasher: Scientific colormaps for making accessible,
  informative and 'cmashing' plots. JOSS 5(46), 2004. BSD-3-Clause.
- colorcet: Kovesi, P. (2015). Good colour maps: how to design them. arXiv:1509.03700;
  Glasbey, C. et al. (2007). Colour displays for categorical images. CC BY 4.0.
