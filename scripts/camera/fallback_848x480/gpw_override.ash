cp d:\gpw_override.ash a:\autoexec.ash
sleep 3
writeb 0xc09de9e8 7
writeb 0xc09de9fb 4
writel 0xc073d664 0
sleep 2
writeb 0xc09de9e8 7
writeb 0xc09de9fb 4
writel 0xc073d664 0
t app msg 0xf0010335 0 0
