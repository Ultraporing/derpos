obj-m := emul.o
ccflags-y := -I$(src)/.. -I$(srctree)
emul-y := pci.o printk.o string.o mem.o work.o page.o igb.o time.o more.o skb.o netdev.o stubs.o phy.o phylink.o mdio.o irqdomain.o r8169.o batch1.o batch2.o batch3.o batch4.o batch5.o usb.o usb_desc.o usb_urb.o batch6.o batch7.o batch8.o batch9.o batch10.o batch11.o batch12.o batch13.o batch14.o batch15.o batch17.o b16_wx_hw.o b16_wx_lib.o b16_wx_ethtool.o b16_wx_mbx.o b16_wx_sriov.o b16_wx_vf.o b16_wx_vf_lib.o b16_wx_vf_common.o b16_wx_ptp.o b17_libeth_rx.o b17_libie_rx.o b17_libie_adminq.o b17_libie_fwlog.o batch18.o batch19.o usb_more.o sha256.o b18_hnae3.o b18_hclge_comm_cmd.o b18_hclge_comm_rss.o b18_hclge_comm_tqp_stats.o
CFLAGS_b18_hclge_comm_cmd.o := -I$(srctree)/drivers/net/ethernet/hisilicon/hns3 -I$(srctree)/drivers/net/ethernet/hisilicon/hns3/hns3_common
CFLAGS_b18_hclge_comm_rss.o := -I$(srctree)/drivers/net/ethernet/hisilicon/hns3 -I$(srctree)/drivers/net/ethernet/hisilicon/hns3/hns3_common
CFLAGS_b18_hclge_comm_tqp_stats.o := -I$(srctree)/drivers/net/ethernet/hisilicon/hns3 -I$(srctree)/drivers/net/ethernet/hisilicon/hns3/hns3_common
