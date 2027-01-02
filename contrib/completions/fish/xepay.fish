# fish completion for xepay (the XEPAY command line client)
#
# Copyright (c) 2026 Aldianokto
# Distributed under the Apache License, see the accompanying
# file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.
#
# Install: copy to ~/.config/fish/completions/xepay.fish
# (or /usr/share/fish/vendor_completions.d/xepay.fish for all users).

function __xepay_needs_command
    # true while no command has been typed (options do not count)
    for word in (commandline -opc)[2..-1]
        if not string match -q -- '-*' $word
            return 1
        end
    end
    return 0
end

function __xepay_using_command
    # true when the first word that is not an option is one of the arguments
    for word in (commandline -opc)[2..-1]
        if not string match -q -- '-*' $word
            contains -- $word $argv
            return $status
        end
    end
    return 1
end

function __xepay_arg_count
    # number of words after the command that are not options
    set -l n 0
    set -l seen 0
    for word in (commandline -opc)[2..-1]
        if string match -q -- '-*' $word
            continue
        end
        if test $seen -eq 0
            set seen 1
        else
            set n (math $n + 1)
        end
    end
    echo $n
end

complete -c xepay -f
complete -c xepay -o testnet -d 'use the test network'
complete -c xepay -o regtest -d 'use the regression test network'
complete -c xepay -o datadir= -r -a '(__fish_complete_directories)' -d 'data directory'
complete -c xepay -o conf= -r -F -d 'configuration file'
complete -c xepay -o pid= -r -F -d 'PID file'
complete -c xepay -o rpcport= -x -d 'RPC port'
complete -c xepay -o rpcbind= -x -d 'RPC address'
complete -c xepay -o rpcuser= -x -d 'RPC user'
complete -c xepay -o rpcpassword= -x -d 'RPC password'
complete -c xepay -o rpcmaxconnections= -x -d 'RPC connections at the same time'
complete -c xepay -o port= -x -d 'P2P port'
complete -c xepay -o bind= -x -d 'P2P listen address'
complete -c xepay -o listen= -x -d 'P2P listen address'
complete -c xepay -o addnode= -x -d 'node to connect to'
complete -c xepay -o bootstrap= -x -d 'bootstrap node'
complete -c xepay -o miningaddress= -x -d 'default mining address'

complete -c xepay -n __xepay_needs_command -a help -d 'show the list of commands'
complete -c xepay -n __xepay_needs_command -a stop -d 'save the chain and stop the node'
complete -c xepay -n __xepay_needs_command -a getinfo -d 'network information'
complete -c xepay -n __xepay_needs_command -a getsupplyinfo -d 'supply and inflation information'
complete -c xepay -n __xepay_needs_command -a getblockchaininfo -d 'blockchain information'
complete -c xepay -n __xepay_needs_command -a getnetworkinfo -d 'network parameters'
complete -c xepay -n __xepay_needs_command -a getpeerinfo -d 'list the connected peers'
complete -c xepay -n __xepay_needs_command -a addnode -d 'add or remove a node, or try one connection'
complete -c xepay -n __xepay_needs_command -a getaddnode -d 'same as addnode'
complete -c xepay -n __xepay_needs_command -a getaddednodeinfo -d 'the added nodes and their state'
complete -c xepay -n __xepay_needs_command -a disconnectnode -d 'close the connection to a node'
complete -c xepay -n __xepay_needs_command -a getconnectioncount -d 'number of connections to other nodes'
complete -c xepay -n __xepay_needs_command -a getcheckpoints -d 'list of active checkpoints'
complete -c xepay -n __xepay_needs_command -a getcheckpoint -d 'print a checkpoint line for a deep block'
complete -c xepay -n __xepay_needs_command -a estimatefee -d 'suggested fee'
complete -c xepay -n __xepay_needs_command -a generatecheckpoints -d 'print a full checkpoint table'
complete -c xepay -n __xepay_needs_command -a getblocktemplate -d 'block template for miners'
complete -c xepay -n __xepay_needs_command -a getblockcount -d 'number of blocks in the chain'
complete -c xepay -n __xepay_needs_command -a getbestblockhash -d 'hash of the latest block'
complete -c xepay -n __xepay_needs_command -a verifychain -d 'verify the integrity of the whole chain'
complete -c xepay -n __xepay_needs_command -a validatemempool -d 'validate every transaction in the mempool'
complete -c xepay -n __xepay_needs_command -a getgenesishash -d 'genesis block hash'
complete -c xepay -n __xepay_needs_command -a getgenesis -d 'genesis block details'
complete -c xepay -n __xepay_needs_command -a getdifficulty -d 'current proof of work difficulty'
complete -c xepay -n __xepay_needs_command -a getnetworkhashrate -d 'estimated network hash rate'
complete -c xepay -n __xepay_needs_command -a getchaintips -d 'information about the chain tips'
complete -c xepay -n __xepay_needs_command -a getlistwallet -d 'list the addresses in the wallet'
complete -c xepay -n __xepay_needs_command -a getcreatewallet -d 'create a new legacy address'
complete -c xepay -n __xepay_needs_command -a getcreatewalletbech32 -d 'create a new Bech32 address'
complete -c xepay -n __xepay_needs_command -a getaddressinfo -d 'information about an address'
complete -c xepay -n __xepay_needs_command -a setlabel -d 'set a label for a wallet address'
complete -c xepay -n __xepay_needs_command -a backupwallet -d 'copy wallet.dat to a destination'
complete -c xepay -n __xepay_needs_command -a dumpprivkey -d 'show the private key of an address'
complete -c xepay -n __xepay_needs_command -a dumpwallet -d 'show all addresses and private keys'
complete -c xepay -n __xepay_needs_command -a importprivkey -d 'import a private key'
complete -c xepay -n __xepay_needs_command -a encryptwallet -d 'encrypt the wallet with a password'
complete -c xepay -n __xepay_needs_command -a walletpassphrase -d 'unlock the wallet'
complete -c xepay -n __xepay_needs_command -a walletlock -d 'lock the wallet'
complete -c xepay -n __xepay_needs_command -a getaddtowallet -d 'use the default wallet address for mining'
complete -c xepay -n __xepay_needs_command -a getaddtoaddress -d 'set a mining address by hand'
complete -c xepay -n __xepay_needs_command -a getblockhash -d 'hash of the block at a height'
complete -c xepay -n __xepay_needs_command -a getblockheader -d 'header of a block'
complete -c xepay -n __xepay_needs_command -a getblock -d 'details of a block'
complete -c xepay -n __xepay_needs_command -a getrawtransaction -d 'details of a transaction'
complete -c xepay -n __xepay_needs_command -a decoderawtransaction -d 'decode a transaction'
complete -c xepay -n __xepay_needs_command -a testmempoolaccept -d 'test whether the mempool would accept a transaction'
complete -c xepay -n __xepay_needs_command -a getmempoolinfo -d 'mempool summary'
complete -c xepay -n __xepay_needs_command -a getmetrics -d 'node counters since start'
complete -c xepay -n __xepay_needs_command -a dumpsnapshot -d 'save all accounts to a snapshot file'
complete -c xepay -n __xepay_needs_command -a verifysnapshot -d 'check a snapshot file'
complete -c xepay -n __xepay_needs_command -a getaccountproof -d 'account with a Merkle proof against the state root'
complete -c xepay -n __xepay_needs_command -a getaddresstxs -d 'history of an address (needs xepayd -addrindex)'
complete -c xepay -n __xepay_needs_command -a getrichlist -d 'the largest accounts and where their coins came from'
complete -c xepay -n __xepay_needs_command -a txpoolstatus -d 'pending and queued transaction counts'
complete -c xepay -n __xepay_needs_command -a txpoolcontent -d 'pending and queued transactions by sender'
complete -c xepay -n __xepay_needs_command -a getnonce -d 'next expected nonce of an address'
complete -c xepay -n __xepay_needs_command -a generatetoaddress -d 'mine blocks to an address'
complete -c xepay -n __xepay_needs_command -a sendtoaddress -d 'send coins'
complete -c xepay -n __xepay_needs_command -a sendmessage -d 'broadcast an on-chain message'
complete -c xepay -n __xepay_needs_command -a getmessages -d 'fetch on-chain messages'
complete -c xepay -n __xepay_needs_command -a getbalance -d 'balance of an address or of the wallet'
complete -c xepay -n __xepay_needs_command -a submitblock -d 'submit a block from a JSON file'

complete -c xepay -n '__xepay_using_command addnode getaddnode; and test (__xepay_arg_count) -eq 1' -a 'add remove onetry'
complete -c xepay -n '__xepay_using_command sendtoaddress; and test (__xepay_arg_count) -eq 0' -a sendall
complete -c xepay -n '__xepay_using_command backupwallet submitblock; and test (__xepay_arg_count) -eq 0' -F
