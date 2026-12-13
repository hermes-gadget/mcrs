# ESP32 MCFS conversion

This changes the volume layout **only on conversion from MCFS**. Existing
LittleFS and factory-blank partitions retain the original geometry. No partition
table changes are needed. Do not downgrade a converted unit to firmware that
only understands the full partition. Export the settings first. A raw backup
must cover the whole `meshcore` partition, including its first three sectors.

The first two 4 KiB sectors hold the original MCFS record (20 bytes of header
and key, then up to 4096 bytes). Sector 2 holds two 16-byte records. LittleFS
starts in sector 3. Neither format nor file operations can address the first
three sectors through the shortened partition handle.

| Power cut | Next boot |
| --- | --- |
| Before or during `MCRS:MCFS:STAGE1` | Require an intact MCFS header and erased destination. Finish only compatible NOR bit transitions. |
| During format | With a verified stage record, mount the destination or restart a corrupt format in the destination only. |
| During save | Repair pending moves, write an absent file or compare an existing one. Never overwrite a conflicting file. |
| During `MCRS:LFS3:READY1` | Remount and compare again before completing the selector. |
| During MCFS retirement or later | Use only the converted filesystem. Never replay the stale original. Interrupted erasure can leave residual legacy data. |

On unexpected data or a read error, keep the partition intact for local
recovery. In particular, do not clear the selector to attempt a second import.
